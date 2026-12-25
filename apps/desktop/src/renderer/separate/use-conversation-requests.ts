// What a conversation in a window of its own opens outside itself, done here as for the conversations of this window.
import { useEffect, useRef } from 'react';

import type { AppSessionCommands } from '../app-root/use-app-session-commands';
import type { AppSessionLifecycle } from '../app-root/use-app-session-lifecycle';
import type { AppTabWorkflow } from '../app-root/use-app-tab-workflow';
import type { AppWorkbenchHubs } from '../app-root/use-app-workbench-hubs';
import type { AppWorkspaceShell } from '../app-root/use-app-workspace-shell';
import { useComposerElementActionValues } from '../app-root/use-composer-element-actions';
import { t } from '../i18n';
import { OPEN_IMPORTED_SESSION_EVENT, type OpenImportedSessionDetail } from '../import-conversation-events';
import { showErrorToast } from '../notifications';
import { requestOpenDockTab } from '../open-dock-tab-event';
import { useStableEvent } from '../use-stable-event';
import {
  answerConversationRequests,
  type ConversationRequestHandlers,
  type ConversationRequests,
} from './conversation-requests';
import { separateWindows } from './out-parts';
import { restorePart } from './part-state';
import type { SeparateWindowsSide } from './use-separate-windows';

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
    'open-fork': async ({ sessionId, handover }) => {
      await restorePart({ kind: 'conversation', sessionId }, handover);
      const detail: OpenImportedSessionDetail = { sessionId };
      window.dispatchEvent(new CustomEvent(OPEN_IMPORTED_SESSION_EVENT, { detail }));
    },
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
    'open-view': ({ sessionId, view }) => showPanelOfOut(view, sessionId),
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
    if (name === 'reveal-terminal')
      showPanelOfOut('terminal', (detail as ConversationRequests['reveal-terminal']).sessionId);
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

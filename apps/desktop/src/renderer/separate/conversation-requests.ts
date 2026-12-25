// What a conversation in a window of its own opens outside itself goes to the main window: another session, a file, a
// folder or a diff, the browser, terminal and visualize panels, settings, projects, the palette and a new task. The main
// window does with each what it does when its own conversation asks.
import { OPEN_AGENT_PANEL_EVENT } from '../agent-panel-tab';
import { OPEN_TASK_SESSION_EVENT } from '../agent-task-events';
import { onBrowserPageRevealRequested, requestBrowserPage, revealBrowserPane } from '../browser-page-request';
import type { ComposerOpenView } from '../composer-element-actions';
import { OPEN_CONNECTORS_EVENT } from '../connector-connect';
import { OPEN_AGENTS_VIEW_EVENT } from '../mixy-identity';
import { OPEN_AUTH_SETTINGS_EVENT } from '../open-auth-settings-event';
import { OPEN_DOCK_TAB_EVENT, SET_DOCK_OPEN_EVENT } from '../open-dock-tab-event';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event';
import { OPEN_CONNECTION_SETTINGS_EVENT } from '../remote-claim-events';
import { NEW_SCHEDULE_REQUEST_EVENT } from '../routine-editor-request';
import { OPEN_SESSION_LINK_EVENT } from '../session-link-events';
import { SESSION_SEARCH_OPEN_EVENT } from '../session-search';
import { activeSessionTerminalId, queueTerminalInput, takePendingTerminalInput } from '../session-terminal-tabs';
import type { SettingsCategory } from '../settings/settings-items';
import type { SettingsSection } from '../slash-commands';
import { onTerminalRevealRequested, revealSessionTerminalTab } from '../terminal-command-request';
import { onVisualizeRevealRequested, revealVisualizeTab, visualizeStateFor } from '../visualize-store';
import { NEW_TASK_IN_WORKTREE_EVENT } from '../worktree-session-events';
import type { DesktopModelSelection } from '../../shared/contract';
import type { SeparateMessage, SeparateWindowsApi } from '../../shared/separate-window';

export interface ConversationRequests {
  'open-session': { sessionId: string };
  /** A new task in place of the conversation: with `inherit` it takes over its settings (/clear). */
  'new-task': { sessionId: string; inherit: boolean; projectless?: boolean };
  'inherit-session': { sessionId: string; route: DesktopModelSelection; compact?: boolean };
  'open-file': {
    sessionId: string;
    project: string;
    rel: string;
    line?: number;
    accessToken?: string;
    column?: number;
  };
  'open-folder': { sessionId: string; project: string; rel: string };
  'open-session-diff': { sessionId: string };
  'open-view': { sessionId: string; view: ComposerOpenView; projectPath: string };
  'open-palette': { mode: 'files' | 'commands' | 'find' };
  'open-sessions': Record<string, never>;
  'open-projects': Record<string, never>;
  'add-project': Record<string, never>;
  'open-settings': { section: SettingsSection | SettingsCategory | null };
  /** The user asked for it: the panel shows although they closed it before. */
  'reveal-browser': { sessionId: string; url?: string };
  'reveal-terminal': { sessionId: string; terminalId?: string; input: string[] };
  'reveal-visualize': { sessionId: string; tabId: string };
  /** An event the app shell listens to. */
  event: { type: string; detail: unknown };
}

type RequestName = keyof ConversationRequests;
export type ConversationRequestHandlers = {
  [Name in Exclude<RequestName, 'event' | 'reveal-browser' | 'reveal-terminal' | 'reveal-visualize'>]: (
    detail: ConversationRequests[Name]
  ) => void;
};

/** News for the main window, which shows nothing for it. */
const GIT_CHANGED = 'mixdog:git-changed';
const SHELL_EVENTS: ReadonlySet<string> = new Set([
  OPEN_AGENT_PANEL_EVENT,
  OPEN_AGENTS_VIEW_EVENT,
  OPEN_AUTH_SETTINGS_EVENT,
  OPEN_CONNECTION_SETTINGS_EVENT,
  OPEN_CONNECTORS_EVENT,
  OPEN_DOCK_TAB_EVENT,
  OPEN_PROVIDER_SETTINGS_EVENT,
  OPEN_SESSION_LINK_EVENT,
  OPEN_TASK_SESSION_EVENT,
  NEW_SCHEDULE_REQUEST_EVENT,
  NEW_TASK_IN_WORKTREE_EVENT,
  SESSION_SEARCH_OPEN_EVENT,
  SET_DOCK_OPEN_EVENT,
  GIT_CHANGED,
]);

type Tell = (message: SeparateMessage) => void;

export function askMainWindow<Name extends RequestName>(
  tell: Tell,
  name: Name,
  detail: ConversationRequests[Name]
): void {
  tell({ name, detail, raise: true });
}

/** In the conversation's own window: what its parts ask of an app shell goes to the main one. */
export function forwardShellRequests(tell: Tell): () => void {
  const forward = (event: Event) => {
    const { type, detail } = event as CustomEvent<unknown>;
    const message = { name: 'event', detail: { type, detail: detail ?? null } };
    tell(type === GIT_CHANGED ? message : { ...message, raise: true });
  };
  for (const type of SHELL_EVENTS) window.addEventListener(type, forward);
  const stops = [
    // An agent's own request reaches the main window from the core.
    onBrowserPageRevealRequested(({ sessionId, url, agent }) => {
      if (!agent) askMainWindow(tell, 'reveal-browser', { sessionId, ...(url ? { url } : {}) });
    }),
    onTerminalRevealRequested((sessionId) => {
      const terminalId = activeSessionTerminalId(sessionId);
      askMainWindow(tell, 'reveal-terminal', {
        sessionId,
        ...(terminalId ? { terminalId } : {}),
        input: terminalId ? takePendingTerminalInput(terminalId) : [],
      });
    }),
    onVisualizeRevealRequested((sessionId) => {
      const tabId = visualizeStateFor(sessionId).active;
      if (tabId) askMainWindow(tell, 'reveal-visualize', { sessionId, tabId });
    }),
  ];
  return () => {
    for (const type of SHELL_EVENTS) window.removeEventListener(type, forward);
    for (const stop of stops) stop();
  };
}

/** In the main window: answers what conversations in windows of their own ask, and the files a terminal in one links to. */
export function answerConversationRequests(
  separate: Pick<SeparateWindowsApi, 'on'>,
  handlers: ConversationRequestHandlers
): () => void {
  return separate.on((event) => {
    if (event.type !== 'message') return;
    const { name, detail } = event.message as { name: RequestName; detail: never };
    if (event.part.kind !== 'conversation' && !(event.part.kind === 'terminal' && name === 'open-file')) return;
    if (name === 'event') {
      const { type, detail: carried } = detail as ConversationRequests['event'];
      if (SHELL_EVENTS.has(type)) window.dispatchEvent(new CustomEvent(type, { detail: carried }));
    } else if (name === 'reveal-browser') {
      const { sessionId, url } = detail as ConversationRequests['reveal-browser'];
      if (url) requestBrowserPage(sessionId, url);
      else revealBrowserPane(sessionId);
    } else if (name === 'reveal-terminal') {
      const { sessionId, terminalId, input } = detail as ConversationRequests['reveal-terminal'];
      if (terminalId) for (const line of input) queueTerminalInput(terminalId, line);
      revealSessionTerminalTab(sessionId, terminalId);
    } else if (name === 'reveal-visualize') {
      const { sessionId, tabId } = detail as ConversationRequests['reveal-visualize'];
      revealVisualizeTab(sessionId, tabId);
    } else handlers[name]?.(detail);
  });
}

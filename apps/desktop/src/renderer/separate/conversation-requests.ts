// What a conversation in a window of its own opens outside itself goes to the main window: another session, settings,
// the app update, projects, the palette, a new task, and a panel of its that stands elsewhere. The main window does with
// each what it does when its own conversation asks. A window of another part asks for some of it too (ALSO_ASKED).
import { OPEN_TASK_SESSION_EVENT } from '../agent-task-events';
import { OPEN_CONNECTORS_EVENT } from '../connector-connect';
import { OPEN_AGENTS_VIEW_EVENT } from '../mixy-identity';
import { OPEN_AUTH_SETTINGS_EVENT } from '../open-auth-settings-event';
import { OPEN_DOCK_TAB_EVENT } from '../open-dock-tab-event';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event';
import { OPEN_CONNECTION_SETTINGS_EVENT } from '../remote-claim-events';
import { NEW_SCHEDULE_REQUEST_EVENT } from '../routine-editor-request';
import { OPEN_SESSION_LINK_EVENT } from '../session-link-events';
import { SESSION_SEARCH_OPEN_EVENT } from '../session-search';
import { activeSessionTerminalId, queueTerminalInput, takePendingTerminalInput } from '../session-terminal-tabs';
import { takeRequestedBuiltInFeature } from '../settings/built-in-feature-request';
import type { BuiltInFeatureId } from '../settings/built-in-feature-registry';
import type { SettingsCategory } from '../settings/settings-items';
import type { SettingsSection } from '../slash-commands';
import { onTerminalRevealRequested, revealSessionTerminalTab } from '../terminal-command-request';
import { NEW_TASK_IN_WORKTREE_EVENT } from '../worktree-session-events';
import type {
  SeparateKind,
  SeparateMessage,
  SeparatePanelKind,
  SeparateWindowsApi,
} from '../../shared/separate-window';
import type { DraftPanePrefs } from '../draft-pane-prefs-store';
import { panelWindow } from './out-parts';
import { forwardSetupLane, hearSetupLane, type SetupLane } from './setup-lanes';

export interface ConversationRequests {
  'open-session': { sessionId: string };
  'new-task': { projectless?: true };
  /** What a draft in the window is to start with: the main window keeps that of every draft, and seeds the next one. */
  'stage-draft': { draftId: string; prefs: Partial<DraftPanePrefs> };
  'open-file': {
    sessionId: string;
    project: string;
    rel: string;
    line?: number;
    accessToken?: string;
    column?: number;
  };
  /** A panel of the conversation that stands elsewhere. */
  'open-view': { sessionId: string; view: SeparatePanelKind };
  'open-palette': { mode: 'files' | 'commands' | 'find' };
  'open-sessions': Record<string, never>;
  'open-projects': Record<string, never>;
  'add-project': Record<string, never>;
  'open-settings': { section: SettingsSection | SettingsCategory | null; builtIn?: BuiltInFeatureId };
  /** The dialog of a downloaded app update. */
  'open-update': Record<string, never>;
  'reveal-terminal': { sessionId: string; terminalId?: string; input: string[] };
  /** What the conversation's lane asks of this PC's settings, or changed in them. */
  'setup-lane': { sessionId: string; lane: SetupLane };
  /** An event the app shell listens to. */
  event: { type: string; detail: unknown };
}

type RequestName = keyof ConversationRequests;
export type ConversationRequestHandlers = {
  [Name in Exclude<RequestName, 'event' | 'reveal-terminal' | 'setup-lane'>]: (
    detail: ConversationRequests[Name]
  ) => void;
};

/** News for the main window, which shows nothing for it. */
const GIT_CHANGED = 'mixdog:git-changed';
const QUIET: ReadonlySet<string> = new Set([GIT_CHANGED, 'stage-draft', 'setup-lane']);
const SHELL_EVENTS: ReadonlySet<string> = new Set([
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
  GIT_CHANGED,
]);

/** What a part that is no conversation asks: the files a terminal links to, and what the Doctor card of settings leads to. */
const ALSO_ASKED: Partial<Record<SeparateKind, readonly RequestName[]>> = {
  terminal: ['open-file'],
  settings: ['open-settings', 'open-update'],
};

type Tell = (message: SeparateMessage) => void;

export function askMainWindow<Name extends RequestName>(
  tell: Tell,
  name: Name,
  detail: ConversationRequests[Name]
): void {
  tell({ name, detail, ...(QUIET.has(name) ? {} : { raise: true }) });
}

export const tellMainWindow: Tell = (message) => window.mixdogDesktop?.separate?.self?.tell(message);

export const askUpdate = (): void => askMainWindow(tellMainWindow, 'open-update', {});

export function askSettings(section: ConversationRequests['open-settings']['section'] = null): void {
  // The built-in whose dialog was asked for here opens in the main window, where Extensions is.
  const builtIn = takeRequestedBuiltInFeature();
  askMainWindow(tellMainWindow, 'open-settings', { section, ...(builtIn ? { builtIn } : {}) });
}

/** In the conversation's own window: what its parts ask of an app shell goes to the main one. */
export function forwardShellRequests(tell: Tell): () => void {
  const forward = (event: Event) => {
    const { type, detail } = event as CustomEvent<unknown>;
    const message = { name: 'event', detail: { type, detail: detail ?? null } };
    tell(QUIET.has(type) ? message : { ...message, raise: true });
  };
  for (const type of SHELL_EVENTS) window.addEventListener(type, forward);
  const stop = onTerminalRevealRequested((sessionId) => {
    if (!panelWindow('terminal', sessionId)) return;
    const terminalId = activeSessionTerminalId(sessionId);
    askMainWindow(tell, 'reveal-terminal', {
      sessionId,
      ...(terminalId ? { terminalId } : {}),
      input: terminalId ? takePendingTerminalInput(terminalId) : [],
    });
  });
  const stopLane = forwardSetupLane((sessionId, lane) => askMainWindow(tell, 'setup-lane', { sessionId, lane }));
  return () => {
    for (const type of SHELL_EVENTS) window.removeEventListener(type, forward);
    stop();
    stopLane();
  };
}

/** In the main window: answers what conversations in windows of their own ask, and the parts of ALSO_ASKED. */
export function answerConversationRequests(
  separate: Pick<SeparateWindowsApi, 'on'>,
  handlers: ConversationRequestHandlers
): () => void {
  return separate.on((event) => {
    if (event.type !== 'message') return;
    const { name, detail } = event.message as { name: RequestName; detail: never };
    if (event.part.kind !== 'conversation' && !ALSO_ASKED[event.part.kind]?.includes(name)) return;
    if (name === 'event') {
      const { type, detail: carried } = detail as ConversationRequests['event'];
      if (SHELL_EVENTS.has(type)) window.dispatchEvent(new CustomEvent(type, { detail: carried }));
    } else if (name === 'reveal-terminal') {
      const { sessionId, terminalId, input } = detail as ConversationRequests['reveal-terminal'];
      if (terminalId) for (const line of input) queueTerminalInput(terminalId, line);
      revealSessionTerminalTab(sessionId, terminalId);
    } else if (name === 'setup-lane') {
      const { sessionId, lane } = detail as ConversationRequests['setup-lane'];
      hearSetupLane(sessionId, lane);
    } else handlers[name]?.(detail);
  });
}

import { useEffect, useState, useSyncExternalStore } from 'react';
import { type SeparateHandover, type SeparatePart, separateKey } from '../../shared/separate-window';
import { useSessionCatalog } from '../app-session-catalog';
import { showErrorToast } from '../desktop-toasts';
import { t } from '../i18n';
import { terminalPaneModule } from '../lazy-widgets';
import { resolveAbsoluteLocalPath } from '../local-link-resolver';
import { SessionTerminalTabs } from '../SessionTerminalTabs';
import {
  getSessionTerminalTabs,
  giveTerminalTabs,
  holdsTerminalTabs,
  openSessionTerminalTab,
  returnTerminalTabs,
  sessionTerminalCwd,
  subscribeSessionTerminalTabs,
  takeTerminalTabs,
} from '../session-terminal-tabs';
import { setTerminalCarry, type TerminalCarry } from '../terminal-carry';
import { requestTerminalFocus } from '../terminal-command-request';
import { registerTerminalPathOpener, type TerminalPathRequest } from '../terminal-links';
import { endTerminalTab } from '../terminal-tab-end';
import { askMainWindow } from './conversation-requests';
import { useCoverHeld } from './cover';
import type { SeparateReturn, SeparateSurface, SeparateSurfaceProps } from './surface';

type TerminalPart = SeparatePart & { kind: 'terminal' };

const noop = (): void => undefined;

/** Each terminal shown as it stood, by tab id; a tab behind another has nothing the core does not replay. */
type TerminalHandover = {
  activeId?: string;
  carries?: Record<string, TerminalCarry>;
  /** What a separate window held (giveTerminalTabs). */
  held?: unknown;
};

async function collect(part: TerminalPart): Promise<SeparateHandover> {
  const held = giveTerminalTabs();
  const { tabs, activeId } = held ?? getSessionTerminalTabs(part.sessionId);
  const ids = tabs.map((tab) => tab.id).filter((id) => held || !part.tabIds || part.tabIds.includes(id));
  const pane = terminalPaneModule.peek();
  const carries: Record<string, TerminalCarry> = {};
  await Promise.all(
    ids.map(async (id) => {
      const carry = await pane?.collectTerminalCarry(id);
      if (carry) carries[id] = carry;
    })
  );
  return {
    activeId: ids.includes(activeId) ? activeId : (ids[0] ?? ''),
    carries,
    ...(held ? { held } : {}),
  } satisfies TerminalHandover;
}

/** The handed over terminals wait for their panes; one this window still shows goes on here instead. */
function receive({ carries }: TerminalHandover): void {
  for (const [id, carry] of Object.entries(carries ?? {})) {
    if (!terminalPaneModule.peek()?.keepTerminal(id)) setTerminalCarry(id, carry);
  }
}

function restore(part: TerminalPart, handover: SeparateHandover, how: SeparateReturn = 'shown'): void {
  const { activeId, held } = handover as TerminalHandover;
  receive(handover);
  const shown = how === 'shown';
  returnTerminalTabs(separateKey(part), held, shown);
  if (shown && activeId) requestTerminalFocus(part.sessionId, activeId);
}

function end(part: TerminalPart, handover: SeparateHandover): void {
  const held = (handover as TerminalHandover).held as { tabs: readonly { id: string }[] } | undefined;
  const { sessionId, tabIds } = part;
  returnTerminalTabs(separateKey(part), held);
  const ids = held?.tabs.map(({ id }) => id) ?? tabIds ?? getSessionTerminalTabs(sessionId).tabs.map(({ id }) => id);
  for (const id of ids) void endTerminalTab(sessionId, id);
}

/** The terminals of `part` stand in this window from now on, beside those of the session it has. */
export async function takeTerminals(
  part: TerminalPart,
  handover: SeparateHandover,
  onReleased: () => void
): Promise<void> {
  if (holdsTerminalTabs(part.sessionId)) return restore(part, handover);
  const { activeId } = handover as TerminalHandover;
  receive(handover);
  await takeTerminalTabs(separateKey(part), part.sessionId, { ids: part.tabIds, activeId, onReleased });
  requestTerminalFocus(part.sessionId, getSessionTerminalTabs(part.sessionId).activeId);
}

/** A file its terminals link to opens in the main window, which has the editor. */
function openPath(sessionId: string, { path, line, column }: TerminalPathRequest): void {
  resolveAbsoluteLocalPath(path, sessionId)
    .then(({ directory, project, path: rel, accessToken }) => {
      if (directory) return;
      askMainWindow((message) => window.mixdogDesktop.separate?.self?.tell(message), 'open-file', {
        sessionId,
        project,
        rel,
        line,
        accessToken,
        column,
      });
    })
    .catch((error: unknown) => showErrorToast(t('Unable to open file'), error));
}

/** The folder of the session's terminals, '' while no row tells it; `read` once the list was. */
function useSessionFolder(sessionId: string): { folder: string; read: boolean } {
  const { sessions, refreshSessions } = useSessionCatalog(noop, undefined, undefined, false);
  const [read, setRead] = useState(false);
  useEffect(() => {
    void refreshSessions()
      .catch(noop)
      .then(() => setRead(true));
  }, [refreshSessions]);
  return { folder: sessionTerminalCwd(sessions.find(({ id }) => id === sessionId)), read };
}

function Surface({ part, handover, onClose, onToggleMaximize, maximized }: SeparateSurfaceProps<TerminalPart>) {
  const { sessionId } = part;
  const [taken, setTaken] = useState(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a window takes its part once, when it opens.
  useEffect(() => {
    void takeTerminals(part, handover, onClose).then(() => {
      if (!getSessionTerminalTabs(sessionId).tabs.length)
        requestTerminalFocus(sessionId, openSessionTerminalTab(sessionId).id);
      setTaken(true);
    });
  }, []);
  useEffect(() => registerTerminalPathOpener(sessionId, (request) => openPath(sessionId, request)), [sessionId]);
  const { tabs, activeId } = useSyncExternalStore(subscribeSessionTerminalTabs, () =>
    getSessionTerminalTabs(sessionId)
  );
  const { folder, read } = useSessionFolder(sessionId);
  // A shell keeps the folder it starts in: none starts before the session's is known.
  const waits = !taken || (!read && tabs.some((tab) => !tab.cwd));
  useCoverHeld(waits);
  if (waits) return null;
  // While no row tells it, a new tab starts where the one shown did.
  const cwd = folder || tabs.find((tab) => tab.id === activeId)?.cwd || null;
  return (
    <SessionTerminalTabs
      sessionId={sessionId}
      cwd={cwd}
      active
      expanded={maximized}
      onToggleExpanded={onToggleMaximize}
      onClose={onClose}
    />
  );
}

export const terminalSurface: SeparateSurface<TerminalPart> = { kind: 'terminal', Surface, collect, restore, end };

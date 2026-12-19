import { useEffect, useMemo, useReducer, useRef, useState } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import { displaySessionTitle, sessionDisplayTitle } from './session-display-title';
import { t } from './i18n';
import type { NavigationSelection, WorkspaceTab } from './navigation';
import { navigationKey } from './text-format';

interface AppSessionTitleProps {
  navigationSelection: NavigationSelection;
  sessions: DesktopSessionSummary[];
  tabs: WorkspaceTab[];
  // biome-ignore lint/suspicious/noConfusingVoidType: callers pass rename callbacks that may return void or a promise
  renameSession: (id: string, title: string) => Promise<unknown> | void;
}

/** How long a session still reads working after its flags drop. A Lead taking its agents' results into a new turn reads
 *  idle between the agent's end and that turn's start (the core's notifier waits the same hand-off out); its spinner and
 *  place must not blink through it. */
export const WORKING_HOLD_MS = 300;

const sameIds = (left: ReadonlySet<string>, right: ReadonlySet<string>) =>
  left.size === right.size && [...left].every((id) => right.has(id));

/** `live`, plus each session that left it less than `holdMs` ago. */
export function useHeldWorkingIds(live: ReadonlySet<string>, holdMs = WORKING_HOLD_MS): ReadonlySet<string> {
  const shown = useRef<ReadonlySet<string>>(live);
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  const [, settle] = useReducer((count: number) => count + 1, 0);
  const lingering = [...shown.current].filter((id) => !live.has(id));
  const held = lingering.length === 0 ? live : new Set([...live, ...lingering]);
  const result = sameIds(held, shown.current) ? shown.current : held;
  shown.current = result;
  useEffect(() => {
    for (const [id, timer] of timers.current) {
      if (!live.has(id)) continue;
      clearTimeout(timer);
      timers.current.delete(id);
    }
    for (const id of result) {
      if (live.has(id) || timers.current.has(id)) continue;
      timers.current.set(
        id,
        setTimeout(() => {
          timers.current.delete(id);
          shown.current = new Set([...shown.current].filter((shownId) => shownId !== id));
          settle();
        }, holdMs)
      );
    }
  }, [live, result, holdMs]);
  useEffect(() => {
    const pending = timers.current;
    return () => {
      for (const timer of pending.values()) clearTimeout(timer);
      pending.clear();
    };
  }, []);
  return result;
}

export function useAppSessionTitle({ navigationSelection, sessions, tabs, renameSession }: AppSessionTitleProps) {
  const [headerTitleEditingSessionId, setHeaderTitleEditingSessionId] = useState('');
  const [headerTitleDraft, setHeaderTitleDraft] = useState('');
  const [headerTitleInvalid, setHeaderTitleInvalid] = useState(false);

  const selectedSession =
    navigationSelection.kind === 'session'
      ? sessions.find((session) => session.id === navigationSelection.id)
      : undefined;

  const currentSessionTitle = selectedSession ? sessionDisplayTitle(selectedSession, t('Untitled session')) : '';

  const liveWorkingIds = useMemo(
    () =>
      new Set(
        sessions
          .filter((session) => session.leadWorking === true || session.agentWorking === true)
          .map((session) => session.id)
      ),
    [sessions]
  );
  const workingSessionIds = useHeldWorkingIds(liveWorkingIds);

  const visibleSessionTitle =
    currentSessionTitle ||
    displaySessionTitle(tabs.find((tab) => tab.key === navigationKey(navigationSelection))?.title || '') ||
    t('New task');

  const openHeaderTitleEditor = () => {
    if (!selectedSession) return;
    setHeaderTitleDraft(visibleSessionTitle);
    setHeaderTitleInvalid(false);
    setHeaderTitleEditingSessionId(selectedSession.id);
  };

  const closeHeaderTitleEditor = () => {
    setHeaderTitleEditingSessionId('');
    setHeaderTitleDraft('');
    setHeaderTitleInvalid(false);
  };

  const commitHeaderTitleEditor = (fromBlur = false) => {
    if (!selectedSession) return closeHeaderTitleEditor();
    const title = headerTitleDraft.trim();
    if (!title) {
      setHeaderTitleInvalid(true);
      if (fromBlur) closeHeaderTitleEditor();
      return;
    }
    closeHeaderTitleEditor();
    if (title !== visibleSessionTitle) void renameSession(selectedSession.id, title);
  };

  return {
    headerTitleEditingSessionId,
    headerTitleDraft,
    setHeaderTitleDraft,
    headerTitleInvalid,
    selectedSession,
    currentSessionTitle,
    workingSessionIds,
    visibleSessionTitle,
    openHeaderTitleEditor,
    closeHeaderTitleEditor,
    commitHeaderTitleEditor,
  };
}

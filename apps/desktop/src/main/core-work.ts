// What runs on this PC's core, for keep-awake and the taskbar flash: turns and agents from the session rows, background
// jobs from the core's `hostShellJobs` section.
import type { DesktopSessionSummary } from '../shared/contract';
import type { DesktopShellJobsState } from '../shared/contract-session';
import type { ProtocolConnection } from './protocol/connection';

export interface CoreWorkOptions {
  connection: Pick<ProtocolConnection, 'onEvent' | 'onStoreChange' | 'snapshot' | 'watchSection'>;
  /** The whole roster, after each change of it and after each list read. */
  subscribeSessions(listener: (sessions: DesktopSessionSummary[]) => void): () => void;
  /** Until when the work that runs now keeps the PC awake (epoch ms): `Infinity` for a turn or an agent, the newest job's
   *  limit for background jobs alone, 0 with nothing running or while the core cannot be heard. */
  holdUntil(until: number): void;
  /** A session's own turn ended (its agents may work on). */
  turnEnded(sessionId: string): void;
}

/** How long a background job counts as work, from its own start: a forgotten dev server must not keep a laptop on battery
 *  awake for good. */
const JOB_HOLD_MS = 2 * 60 * 60 * 1000;

/** When the newest running job stops counting as work (epoch ms), 0 with none running. */
const jobsHoldUntil = (entry: { value: unknown } | undefined): number => {
  const jobs = (entry?.value as DesktopShellJobsState | null | undefined)?.jobs ?? [];
  return Math.max(0, ...jobs.map((job) => Number(job.startedAt) + JOB_HOLD_MS));
};

/** Returns the removal of the observers. */
export function observeCoreWork({
  connection,
  subscribeSessions,
  holdUntil,
  turnEnded,
}: CoreWorkOptions): () => void {
  const held = connection.snapshot();
  // A core that is gone cannot say its work ended: what it last said counts only while its app feed is up.
  let live = held.status === 'ready';
  let sessionsWork = false;
  let jobsHold = jobsHoldUntil(held.entries.find((entry) => entry.section === 'hostShellJobs'));
  /** The sessions whose own turn runs and whose end is to be told. */
  const turns = new Set<string>();
  const publish = (): void => {
    if (!live) holdUntil(0);
    else holdUntil(sessionsWork ? Infinity : jobsHold);
  };

  const offStore = connection.onStoreChange((change) => {
    if (change.type === 'appSnapshot') {
      // The core cannot tell what was missed: the list read after its snapshot says which sessions work now.
      live = true;
      sessionsWork = false;
      turns.clear();
    } else if (change.type === 'subscription' && change.feedId === 'app') live = change.state === 'restored';
    else return;
    publish();
  });
  const offEvent = connection.onEvent((event) => {
    if (event.type === 'status') {
      // `ready` comes before the app feed is back.
      if ((event as { status: { state: string } }).status.state === 'ready') return;
      live = false;
      return publish();
    }
    if (event.type !== 'notification') return;
    // A row's own edge, not the roster, which joins turns that follow one another.
    const { method, params } = (event as { notification: { method: string; params?: unknown } }).notification;
    if (method === 'thread/deleted' || method === 'thread/unlisted' || method === 'thread/archived') {
      turns.delete(String((params as { threadId?: unknown } | undefined)?.threadId ?? ''));
      return;
    }
    if (method !== 'thread/started' && method !== 'thread/summary/updated') return;
    const thread = (params as { thread?: { id?: unknown; leadWorking?: unknown; archived?: unknown } } | undefined)
      ?.thread;
    if (typeof thread?.id !== 'string') return;
    // An archived session's turn runs on, its end is not told.
    if (thread.archived === true) turns.delete(thread.id);
    else if (thread.leadWorking === true) turns.add(thread.id);
    else if (turns.delete(thread.id)) turnEnded(thread.id);
  });
  const offJobs = connection.watchSection('hostShellJobs', (entry) => {
    jobsHold = jobsHoldUntil(entry);
    publish();
  });
  const offSessions = subscribeSessions((sessions) => {
    sessionsWork = sessions.some((session) => session.working === true);
    // The turns that already ran when main began to look, or when the core came back.
    for (const { id, leadWorking, archived } of sessions) if (leadWorking === true && archived !== true) turns.add(id);
    publish();
  });
  publish();
  return () => {
    offStore();
    offEvent();
    offJobs();
    offSessions();
  };
}

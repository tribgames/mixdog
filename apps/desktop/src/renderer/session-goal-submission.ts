import { createContext, createElement, useContext, useRef, type ReactNode } from 'react';
import type { GoalSnapshot } from './desktop-types';

export const GoalSubmissionContext = createContext('');

/** What the island's Goal segment shows: the goal and the to-do list, or, beside the session panel with its Goal
 *  section hidden, only a goal not finished yet. */
export type GoalIslandShows = 'all' | 'unfinished';
export const GoalIslandShowsContext = createContext<GoalIslandShows>('all');

// Kept outside SessionGoalIsland so the composer island can provide the
// submission scope while the Goal module loads only for a session that has a
// Goal. It adds no element: the Goal is a direct segment of the island pill.
export function SessionGoalHost({
  children,
  submissionId = '',
  shows = 'all',
}: {
  children?: ReactNode;
  submissionId?: string;
  shows?: GoalIslandShows;
}) {
  return createElement(
    GoalSubmissionContext.Provider,
    { value: submissionId },
    createElement(GoalIslandShowsContext.Provider, { value: shows }, children)
  );
}

// Clock/transport publications are not a new goal. Only an actual change to
// its identity, lifecycle, or work should release the previous-turn mask.
function goalRevision(goal: GoalSnapshot | null): string {
  if (!goal) return '';
  return JSON.stringify([
    goal.id,
    goal.createdAt,
    goal.status,
    goal.title,
    goal.objective,
    goal.blocker,
    goal.completedAt,
  ]);
}

/** The goal's own snapshot owner decides when its old chrome is superseded.
 * A transcript acknowledgement must not reveal a stale goal lane again. */
export function useGoalAfterSubmission(goal: GoalSnapshot | null, sessionId: string) {
  const submission = useContext(GoalSubmissionContext);
  const revision = goalRevision(goal);
  const complete = goal?.status === 'complete' || goal?.status === 'stopped';
  const state = useRef({ sessionId, submission, revision, complete, suppressed: '' });
  const previous = state.current;
  let suppressed = previous.sessionId === sessionId ? previous.suppressed : '';
  if (submission !== previous.submission && previous.sessionId === sessionId) {
    // A next-turn prompt retires completed work, not a continuing or paused
    // goal. This decision belongs to the goal lane, never the diff lane.
    suppressed = submission && previous.complete ? previous.revision : '';
  }
  if (revision !== suppressed) suppressed = '';
  state.current = { sessionId, submission, revision, complete, suppressed };
  return suppressed ? null : goal;
}

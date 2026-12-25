// Starts that were unanswered as their Studio went to another window. The window that asked may have ended before the
// answer: the run is then found among the core's runs, and its inputs are its own from there on.
import { MEDIA_JOBS_FEED_ID } from '../shared/contract-sections';
import { sectionStoreFor } from './section-store';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { acquireScopedFeed } from './studio-scoped-feed';

export interface StudioAsk {
  id: string;
  request: QueuedMediaRequest;
  /** Runs that are not this start's: those there were when it was made, and those known by their own request. */
  before: string[];
}

const awaited = new Map<string, StudioAsk>();
/** Starts whose run this window found before it heard their answer. */
const matched = new Set<string>();
let found: (job: StudioMediaJob) => void = () => undefined;
let stopFollowing: (() => void) | null = null;

/** The core answers a start only once its run exists, and names the run as it was asked for. */
function runOf({ request, before }: StudioAsk, run: StudioMediaJob & { edit?: string }): boolean {
  return (
    !before.includes(run.id) &&
    run.lane === request.lane &&
    run.kind === request.kind &&
    run.model === request.model &&
    run.prompt === request.prompt.trim() &&
    (run.boardId ?? '') === (request.boardId ?? '') &&
    (run.edit ?? '') === (request.edit?.id ?? '')
  );
}

function stopWhenAnswered(): void {
  if (awaited.size) return;
  stopFollowing?.();
  stopFollowing = null;
}

function follow(): void {
  const api = window.mixdogDesktop;
  const sections = sectionStoreFor(api);
  if (stopFollowing || !sections) return;
  const look = () => {
    for (const ask of [...awaited.values()]) {
      const run = sections
        .list('mediaJobs')
        .map((entry) => entry.value as StudioMediaJob)
        .find((entry) => runOf(ask, entry));
      if (!run) continue;
      awaited.delete(ask.id);
      matched.add(ask.id);
      for (const other of awaited.values()) other.before.push(run.id);
      if (run.status !== 'canceled') found({ ...run, request: ask.request });
    }
    stopWhenAnswered();
  };
  const unsubscribe = sections.subscribe('mediaJobs', look);
  const lease = acquireScopedFeed(api.sections, MEDIA_JOBS_FEED_ID);
  stopFollowing = () => {
    unsubscribe();
    lease.release();
  };
  // A lost connection subscribes again as the runs' own followers do.
  void lease.subscribe.then(look, () => undefined);
}

/** Waits for the runs of `asks`, each answered once to `onFound` with its request. */
export function awaitStudioAsks(asks: readonly StudioAsk[], onFound: (job: StudioMediaJob) => void): void {
  found = onFound;
  for (const ask of asks) awaited.set(ask.id, { ...ask, before: [...ask.before] });
  if (awaited.size) follow();
}

export const awaitedStudioAsks = (): StudioAsk[] => [...awaited.values()];

/** The start `id` answered with `job`, or was refused; false where this window knows of no such start. */
export function answerStudioAsk(id: string, job: StudioMediaJob | null): boolean {
  if (!awaited.delete(id)) return matched.has(id);
  if (job) {
    for (const other of awaited.values()) other.before.push(job.id);
    found(job);
  }
  stopWhenAnswered();
  return true;
}

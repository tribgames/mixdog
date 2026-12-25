// Starts that were unanswered as their Studio went to another window. Each has an id made as it was pressed; main carries the
// start and gives its answer, a run or a refusal, to the window that shows the Studio by then.
import type { StudioStartAnswer, StudioStartsApi } from '../shared/separate-window';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import type { MediaJob, StudioApi } from './studio-support';

export interface StudioAsk {
  id: string;
  request: QueuedMediaRequest;
}

/** The run as it started, null where the core gave none; or why there is none. */
export type StudioAnswer = { job: StudioMediaJob | null } | { refused: unknown };

/** Absent where the Studio has no window of its own (phone, browser, a server's window): a start is then the window's. */
export const studioStartsOf = (api: StudioApi | undefined): StudioStartsApi | undefined => api?.separate?.studioStarts;

/** What main answered of the start of `request`. */
export function studioAnswerOf(told: StudioStartAnswer, request: QueuedMediaRequest): StudioAnswer {
  if ('refused' in told) {
    const { message, ...rest } = told.refused;
    return { refused: Object.assign(new Error(message), rest) };
  }
  const run = told.run as MediaJob | null;
  return { job: run ? { ...run, request } : null };
}

const awaited = new Map<string, { ask: StudioAsk; answer?: StudioAnswer }>();

/** Waits for the answers of `asks` alone from now on; `answered` is called as each comes. */
export function awaitStudioAsks(asks: readonly StudioAsk[], answered: () => void): void {
  awaited.clear();
  const starts = studioStartsOf(window.mixdogDesktop);
  if (!starts) return;
  for (const ask of asks) {
    const entry: { ask: StudioAsk; answer?: StudioAnswer } = { ask };
    awaited.set(ask.id, entry);
    const come = (answer: StudioAnswer | null) => {
      if (awaited.get(ask.id) !== entry) return;
      if (!answer) {
        awaited.delete(ask.id);
        return;
      }
      entry.answer = answer;
      answered();
    };
    starts.answer(ask.id).then(
      (told) => come(told && studioAnswerOf(told, ask.request)),
      (refused: unknown) => come({ refused })
    );
  }
}

export const awaitedStudioAsks = (): StudioAsk[] => [...awaited.values()].map(({ ask }) => ask);

/** The answers that came, for the pane that shows them now. */
export function takeStudioAnswers(): StudioAnswer[] {
  const taken: StudioAnswer[] = [];
  for (const [id, { answer }] of [...awaited]) {
    if (!answer) continue;
    awaited.delete(id);
    studioStartsOf(window.mixdogDesktop)?.heard(id);
    taken.push(answer);
  }
  return taken;
}

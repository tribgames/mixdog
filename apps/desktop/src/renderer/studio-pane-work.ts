import { answerStudioAsk, type StudioAsk } from './studio-asked-runs';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';
import { tellStudioWindows } from './studio-windows';

/** What a Studio pane has asked for and not yet got: starts of runs, files and originals being read. */
export interface StudioPaneWork {
  run<T>(work: Promise<T>): Promise<T>;
  /** A start is on its way; `before`: the runs there were already. */
  ask(request: QueuedMediaRequest, before: string[]): StudioAsk;
  /** The start answered with `job`, its request on it, or was refused. */
  answered(ask: StudioAsk, job: StudioMediaJob | null): void;
  /** Waits until nothing is on its way, `limitMs` at most. The answer, called as the state is given away, names the runs
   *  that started meanwhile and the starts still on their way, which tell the window the Studio went to once they answer. */
  settle(limitMs: number): Promise<() => { started: StudioMediaJob[]; asked: StudioAsk[] }>;
}

function tellLate({ id }: StudioAsk, job: StudioMediaJob | null): void {
  tellStudioWindows({ type: 'started', ask: id, job });
  // The Studio may be back here by now.
  answerStudioAsk(id, job);
}

export function createStudioPaneWork(): StudioPaneWork {
  const running = new Set<Promise<unknown>>();
  const asked = new Set<StudioAsk>();
  const hearing = new Set<StudioMediaJob[]>();
  const left = new Set<StudioAsk>();
  return {
    run(work) {
      running.add(work);
      const ended = () => void running.delete(work);
      work.then(ended, ended);
      return work;
    },
    ask(request, before) {
      const ask = { id: globalThis.crypto.randomUUID(), request, before };
      asked.add(ask);
      return ask;
    },
    answered(ask, job) {
      asked.delete(ask);
      if (job) for (const heard of hearing) heard.push(job);
      if (left.delete(ask)) tellLate(ask, job);
    },
    async settle(limitMs) {
      const started: StudioMediaJob[] = [];
      hearing.add(started);
      let timer = 0;
      let over = false;
      const limit = new Promise<void>((resolve) => {
        timer = window.setTimeout(() => {
          over = true;
          resolve();
        }, limitMs);
      });
      while (running.size && !over) await Promise.race([Promise.allSettled(running), limit]);
      window.clearTimeout(timer);
      return () => {
        hearing.delete(started);
        for (const ask of asked) left.add(ask);
        return { started, asked: [...asked] };
      };
    },
  };
}

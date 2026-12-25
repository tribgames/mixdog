import type { StudioAsk } from './studio-asked-runs';
import type { QueuedMediaRequest, StudioMediaJob } from './studio-media-types';

/** What a Studio pane has asked for and not yet got: starts of runs, files and originals being read. */
export interface StudioPaneWork {
  run<T>(work: Promise<T>): Promise<T>;
  /** A start is on its way. */
  ask(request: QueuedMediaRequest): StudioAsk;
  /** The start answered with `job`, its request on it, or was refused; false where the window the Studio goes to is to
   *  hear it too. */
  answered(ask: StudioAsk, job: StudioMediaJob | null): boolean;
  /** Waits until nothing is on its way, `limitMs` at most. The answer, called as the state is given away, names the runs
   *  that started meanwhile, and the starts still on their way or refused meanwhile. */
  settle(limitMs: number): Promise<() => { started: StudioMediaJob[]; asked: StudioAsk[] }>;
}

export function createStudioPaneWork(): StudioPaneWork {
  const running = new Set<Promise<unknown>>();
  const asked = new Set<StudioAsk>();
  const hearing = new Set<StudioMediaJob[]>();
  const refused = new Set<StudioAsk>();
  const handedOn = new WeakSet<StudioAsk>();
  return {
    run(work) {
      running.add(work);
      const ended = () => void running.delete(work);
      work.then(ended, ended);
      return work;
    },
    ask(request) {
      const ask = { id: globalThis.crypto.randomUUID(), request };
      asked.add(ask);
      return ask;
    },
    answered(ask, job) {
      asked.delete(ask);
      if (job) for (const heard of hearing) heard.push(job);
      else if (hearing.size) refused.add(ask);
      return !handedOn.has(ask) && !refused.has(ask);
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
        const open = [...asked, ...refused];
        refused.clear();
        for (const ask of open) handedOn.add(ask);
        return { started, asked: open };
      };
    },
  };
}

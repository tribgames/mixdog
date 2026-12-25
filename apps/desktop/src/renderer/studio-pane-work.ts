import type { StudioMediaJob } from './studio-media-types';
import { tellStudioWindows } from './studio-windows';

/** What a Studio pane has asked for and not yet got: starts of runs, files and originals being read. */
export interface StudioPaneWork {
  run<T>(work: Promise<T>): Promise<T>;
  /** A start answered with `job`, its request on it. */
  started(job: StudioMediaJob): void;
  /** Waits until nothing is on its way, `limitMs` at most; answers the runs that started meanwhile. A start still on its
   *  way then tells the window the Studio went to once it answers. */
  settle(limitMs: number): Promise<StudioMediaJob[]>;
}

export function createStudioPaneWork(
  tellLate: (job: StudioMediaJob) => void = (job) => tellStudioWindows({ type: 'started', job })
): StudioPaneWork {
  const running = new Set<Promise<unknown>>();
  const hearing = new Set<StudioMediaJob[]>();
  let left = false;
  return {
    run(work) {
      running.add(work);
      const ended = () => {
        running.delete(work);
        if (!running.size) left = false;
      };
      work.then(ended, ended);
      return work;
    },
    started(job) {
      for (const heard of hearing) heard.push(job);
      if (left) tellLate(job);
    },
    async settle(limitMs) {
      const heard: StudioMediaJob[] = [];
      hearing.add(heard);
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
      hearing.delete(heard);
      left = running.size > 0;
      return heard;
    },
  };
}

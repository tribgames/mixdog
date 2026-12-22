/** Off-screen renders one at a time, across every session. Work marked `first` goes before the rest that waits. */
export function createRenderQueue() {
  interface Place {
    first: boolean;
    start(): void;
  }
  const waiting: Place[] = [];
  let running: Place | undefined;

  const next = (): void => {
    if (running) return;
    running = waiting.shift();
    running?.start();
  };

  return {
    /** `work`'s result once its turn came; null once `signal` aborts. An aborted render gives its place up at once,
     *  even one that does not stop. */
    run<T>(signal: AbortSignal, work: () => Promise<T>, first = false): Promise<T | null> {
      if (signal.aborted) return Promise.resolve(null);
      return new Promise<T | null>((resolve, reject) => {
        const leave = (): void => {
          signal.removeEventListener('abort', onAbort);
          const at = waiting.indexOf(place);
          if (at >= 0) waiting.splice(at, 1);
          if (running !== place) return;
          running = undefined;
          next();
        };
        const onAbort = (): void => {
          resolve(null);
          leave();
        };
        const place: Place = { first, start: () => void work().then(resolve, reject).finally(leave) };
        signal.addEventListener('abort', onAbort, { once: true });
        const behind = first ? waiting.findIndex((other) => !other.first) : -1;
        waiting.splice(behind < 0 ? waiting.length : behind, 0, place);
        next();
      });
    },
  };
}

/** Animation frames a test runs itself: `globals` go to installTestDom, `run` runs what waits for the next frame and
 *  says how much that was. */
export function manualFrames() {
  const waiting = new Map();
  let last = 0;
  return {
    globals: {
      requestAnimationFrame: (callback) => {
        last += 1;
        waiting.set(last, callback);
        return last;
      },
      cancelAnimationFrame: (handle) => void waiting.delete(handle),
    },
    run() {
      const due = [...waiting.values()];
      waiting.clear();
      for (const callback of due) callback(performance.now());
      return due.length;
    },
  };
}

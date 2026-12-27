// The waits of the replay's lease-clock steps, each with one deadline that fails with what was awaited. They hold the real timers:

const realSetTimeout = globalThis.setTimeout;
const realClearTimeout = globalThis.clearTimeout;

export const DEADLINE_MS = 60_000;

/** Rejects with `message` if `promise` has not settled within the deadline: the guard that turns a wait that would never end into a failure. */
export function bounded(promise, message, ms = DEADLINE_MS) {
  let timer;
  const deadline = new Promise((_, reject) => {
    timer = realSetTimeout(() => reject(new Error(`${message} (no answer within ${ms} ms)`)), ms);
  });
  return Promise.race([promise, deadline]).finally(() => realClearTimeout(timer));
}

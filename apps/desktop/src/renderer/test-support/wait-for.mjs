import { act } from 'react';

const REPORT_AFTER_MS = 5_000;
// The real ones: a test that mocks its timers still waits, and still reports, in real time.
const { setTimeout, clearTimeout } = globalThis;

/** Polls `check` between act()-wrapped 20ms ticks until it turns truthy, each tick running `step` first (a test that
 *  drives its own clock moves it there). One that never does ends with the runner's per-file timeout, which kills the
 *  process without a word: a wait still pending after REPORT_AFTER_MS therefore says on stderr where it was called and
 *  for what, and says so when it goes on after all. */
export async function waitFor(check, step) {
  if (check()) return;
  const call = {};
  Error.captureStackTrace(call, waitFor);
  const place = call.stack.split('\n')[1]?.trim();
  let reported = false;
  const report = setTimeout(() => {
    reported = true;
    process.stderr.write(`waitFor still pending ${place}: ${check}\n`);
  }, REPORT_AFTER_MS);
  try {
    while (!check()) {
      await act(async () => {
        await step?.();
        await new Promise((resolve) => setTimeout(resolve, 20));
      });
    }
  } finally {
    clearTimeout(report);
  }
  if (reported) process.stderr.write(`waitFor went on ${place}\n`);
}

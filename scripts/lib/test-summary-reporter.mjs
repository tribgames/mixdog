import { writeFileSync } from 'node:fs';
import { Readable } from 'node:stream';
import { spec } from 'node:test/reporters';
import { createFailureRecorder, TOTALS_ENV } from './test-failure-records.mjs';
import timingReporter from './test-timing-reporter.mjs';

export default async function* summaryReporter(source) {
  const timings = [];
  const totalsPath = process.env[TOTALS_ENV];
  const totals = {};
  const recordFailure = createFailureRecorder();
  async function* events() {
    for await (const event of source) {
      recordFailure(event);
      if ((event.type === 'test:pass' || event.type === 'test:fail') && event.data.nesting === 0) {
        const { name, file, details } = event.data;
        timings.push({
          type: event.type,
          data: { nesting: 0, name, file, details: { duration_ms: details?.duration_ms } },
        });
      }
      const total = totalsPath && event.type === 'test:diagnostic' && !event.data.file && event.data.nesting === 0;
      const [, name, count] = (total && /^(\w+) ([\d.]+)$/.exec(event.data.message)) || [];
      if (name) {
        totals[name] = Number(count);
        continue;
      }
      // A start without its matching pass leaves a pending name in spec's
      // parent stack. Suppress both; fail events carry their own location.
      if (event.type !== 'test:start' && (event.type !== 'test:pass' || event.data.skip || event.data.todo))
        yield event;
    }
  }
  yield* Readable.from(events()).pipe(new spec());
  for await (const slowest of timingReporter(timings)) if (!totalsPath) yield slowest;
  if (totalsPath) writeFileSync(totalsPath, JSON.stringify(totals));
}

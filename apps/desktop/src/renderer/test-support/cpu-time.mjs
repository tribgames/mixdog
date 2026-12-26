// The clock behind cpuUsage may step by 16 ms: enough runs are added up for that to be a small part.
const SLICE_MS = 30;
const SLICES = 5;

/** The CPU milliseconds one run of each of `runs` costs this process, which other processes on the machine do not add to.
 *  Taken in turns: CPU time still stretches while others share the core's caches and clock, and then does so for all alike. */
export async function cpuMsEach(runs) {
  const totals = runs.map(() => ({ spent: 0, count: 0 }));
  for (let slice = 0; slice < SLICES; slice += 1)
    for (const [at, run] of runs.entries()) {
      const from = process.cpuUsage();
      let spent = 0;
      while (spent < SLICE_MS) {
        await run();
        totals[at].count += 1;
        const { user, system } = process.cpuUsage(from);
        spent = (user + system) / 1000;
      }
      totals[at].spent += spent;
    }
  return totals.map(({ spent, count }) => spent / count);
}

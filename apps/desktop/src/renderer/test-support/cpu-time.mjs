// The clock behind cpuUsage may step by 16 ms: enough runs are added up for that to be a small part.
const MEASURED_MS = 150;

/** The CPU milliseconds one `run` costs this process, which other processes on the machine do not add to. */
export async function cpuMsOf(run) {
  const from = process.cpuUsage();
  let runs = 0;
  let spent = 0;
  while (spent < MEASURED_MS) {
    await run();
    runs += 1;
    const { user, system } = process.cpuUsage(from);
    spent = (user + system) / 1000;
  }
  return spent / runs;
}

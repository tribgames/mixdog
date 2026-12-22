/** A stretch of a list, [from, to), that a newer version of it has as [start, end). */
export interface ChangedRun {
  from: number;
  to: number;
  start: number;
  end: number;
}

const REPEATED = -1;

/** Where each item of `items` [from, to) is, REPEATED for one it has more than once there. */
function places(items: readonly string[], from: number, to: number): Map<string, number> {
  const at = new Map<string, number>();
  for (let index = from; index < to; index += 1) at.set(items[index], at.has(items[index]) ? REPEATED : index);
  return at;
}

/** What `after` changes of `before`, in order; every item outside the runs is the same in both. Between what both lists
 *  begin and end with, an item each has once there, in the same order, is the same one, and so are the equal items around
 *  it. */
export function changedRuns(before: readonly string[], after: readonly string[]): ChangedRun[] {
  let from = 0;
  let to = before.length;
  let end = after.length;
  while (from < to && from < end && before[from] === after[from]) from += 1;
  while (to > from && end > from && before[to - 1] === after[end - 1]) {
    to -= 1;
    end -= 1;
  }
  let start = from;
  const runs: ChangedRun[] = [];
  const cut = (runTo: number, runEnd: number) => {
    if (runTo > from || runEnd > start) runs.push({ from, to: runTo, start, end: runEnd });
  };
  const known = places(before, from, to);
  for (const [item, place] of places(after, start, end)) {
    const old = known.get(item) ?? REPEATED;
    if (place < start || old < from) continue;
    let same = 0;
    while (old - same > from && place - same > start && before[old - same - 1] === after[place - same - 1]) same += 1;
    cut(old - same, place - same);
    from = old + 1;
    start = place + 1;
    while (from < to && start < end && before[from] === after[start]) {
      from += 1;
      start += 1;
    }
  }
  cut(to, end);
  return runs;
}

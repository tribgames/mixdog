/** The rows Visualize catches up on when it loads: every roster row, then each session whose turn changed since that
 *  roster, each by its live row where the connection has one (the roster runs behind turn edges). One pass of lookups,
 *  whatever the roster's size. */
export function visualizeCatchUpRows<Row extends { readonly id: string }>(
  roster: readonly Row[],
  changedSince: Iterable<string>,
  liveRow: ((sessionId: string) => Row | undefined) | undefined
): Row[] {
  const rows = new Map<string, Row>();
  for (const row of roster) rows.set(row.id, row);
  for (const sessionId of [...rows.keys(), ...changedSince]) {
    const live = liveRow?.(sessionId);
    if (live) rows.set(sessionId, live);
  }
  return [...rows.values()];
}

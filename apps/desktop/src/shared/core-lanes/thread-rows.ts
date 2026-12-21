import { desktopSessionSummaries, readWithIds, type RowLineage, rowLineage, sessionSummaryOf } from '../desktop-state';
import type { DesktopSessionSummary } from '../contract';
import { cleanIncomingTail } from '../incoming-tail';

type ThreadRow = Record<string, unknown>;

const finite = (value: unknown): number | undefined =>
  typeof value === 'number' && Number.isFinite(value) ? value : undefined;

const projectionInputOf = (row: ThreadRow): ThreadRow => {
  const { classification, projectPath, forkedFromId, ...rest } = row;
  // The core names the inherit source `forkedFromId`; the projection reads `inheritedFromSessionId`.
  if (typeof forkedFromId === 'string' && forkedFromId) rest.inheritedFromSessionId = forkedFromId;
  if (typeof classification === 'string') rest.desktopSession = { classification, projectPath: projectPath ?? null };
  return rest;
};

const withCoreFields = (summary: DesktopSessionSummary, core: ThreadRow): DesktopSessionSummary => {
  const activityAt = finite(core.activityAt);
  const readMessageCount = finite(core.readMessageCount);
  const readRevision = finite(core.readRevision);
  const incomingTail = cleanIncomingTail(core.incomingTail);
  // The core's row says compactCount: 0 for a thread never compacted; the summary has no such field until the first compaction (>= 1).
  const {
    working: _w,
    leadWorking: _l,
    agentWorking: _a,
    compactCount,
    incomingTail: _t,
    ...rest
  } = summary as DesktopSessionSummary & Record<string, unknown>;
  return {
    ...rest,
    ...(typeof compactCount === 'number' && compactCount > 0 ? { compactCount } : {}),
    ...(activityAt ? { activityAt } : {}),
    // An agent's worker sessions are left out of the sidebar; the core's row says `agentSession` itself.
    ...(core.agentSession === true ? { agentSession: true } : {}),
    // The runtime's own activity flags, not the projection's reading of `working` (it would make every working row a lead's).
    ...(core.working === true ? { working: true } : {}),
    ...(core.leadWorking === true ? { leadWorking: true } : {}),
    ...(core.agentWorking === true ? { agentWorking: true } : {}),
    ...(core.archived === true ? { archived: true } : {}),
    ...(core.favorite === true ? { favorite: true } : {}),
    ...(core.agentDeleted === true ? { agentDeleted: true } : {}),
    // The places of the incoming messages past which an unread pill counts: without them a bot's or room's pill reads 1.
    ...(incomingTail ? { incomingTail } : {}),
    ...(readMessageCount === undefined ? {} : { readMessageCount }),
    ...(readRevision === undefined ? {} : { readRevision }),
    ...(core.agentRoom && typeof core.agentRoom === 'object' ? { agentRoom: core.agentRoom } : {}),
  } as DesktopSessionSummary;
};

export function summariesOfThreadRows(
  rows: ReadonlyArray<ThreadRow>,
  titles: Readonly<Record<string, string>> = {},
  names: Readonly<Record<string, string>> = {},
  taskWorkspace = ''
): DesktopSessionSummary[] {
  const byId = new Map<string, ThreadRow>();
  for (const row of rows) byId.set(String(row.id ?? ''), row);
  const summaries = desktopSessionSummaries(rows, titles, names, taskWorkspace, projectionInputOf);
  for (let i = 0; i < summaries.length; i += 1) {
    const summary = summaries[i];
    summaries[i] = withCoreFields(summary, byId.get(summary.id) ?? {});
  }
  return summaries;
}

/** `summariesOfThreadRows` for a list read again after each change: a row object seen before keeps its summary object while
 *  the session it is read with stays the same. The core's rows are replaced when they change, never written to; each id
 *  is in the list once. */
export function createThreadRowSummaries(): (rows: ReadonlyArray<ThreadRow>) => DesktopSessionSummary[] {
  const lineages = new WeakMap<ThreadRow, RowLineage>();
  const kept = new WeakMap<ThreadRow, { readWith: string | undefined; summary: DesktopSessionSummary | null }>();
  const lineageOf = (row: ThreadRow): RowLineage => {
    let lineage = lineages.get(row);
    if (!lineage) {
      lineage = rowLineage(row);
      lineages.set(row, lineage);
    }
    return lineage;
  };
  return (rows) => {
    const readWith = readWithIds(rows.map(lineageOf));
    const summaries: DesktopSessionSummary[] = [];
    for (const row of rows) {
      const mine = readWith.get(lineageOf(row).id);
      let held = kept.get(row);
      if (!held || held.readWith !== mine) {
        const summary = sessionSummaryOf(projectionInputOf(row), readWith);
        held = { readWith: mine, summary: summary && withCoreFields(summary, row) };
        kept.set(row, held);
      }
      if (held.summary) summaries.push(held.summary);
    }
    return summaries;
  };
}

// What the phone stores of its last view (remote-stored-view.ts), and what it takes back: the end of one transcript and the
// session list, as plain settled state. Nothing live and nothing to act on: no running turn, approval, question, queue or goal.
import type { DesktopSessionSummary } from '../shared/contract';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { cachedSessionRow } from './session-catalog-row';
import type { StoredSidebar } from './stored-sidebar';

export interface StoredView {
  rows: DesktopSessionSummary[];
  /** The conversation of `rows` that was open last; '' for none. */
  sessionId: string;
  snapshot: Snapshot | null;
  sidebar: StoredSidebar;
}

const MAX_ROWS = 200;
const MAX_ITEMS = 80;
const MAX_TRANSCRIPT_CHARS = 400_000;
/** One text of a tool call (its arguments, its output). */
const MAX_TOOL_TEXT_CHARS = 16_384;

/** The conversation's own settings and readings: what its composer and header are drawn from. */
const SNAPSHOT_FIELDS = [
  'sessionId',
  'provider',
  'model',
  'sessionProvider',
  'sessionModel',
  'effort',
  'effortAuto',
  'fast',
  'fastCapable',
  'modelParameters',
  'contextPercent',
  'contextTokens',
  'contextDefaultPercent',
  'selectedContextWindow',
  'usedTokens',
  'fallbackUsedTokens',
  'autoCompactTokenLimit',
  'displayContextWindow',
  'contextWindow',
  'rawContextWindow',
  'workflow',
  'orchestrationMode',
  'cwd',
  'project',
  'currentProject',
  'desktopSessionTitle',
] as const;
const STATS_FIELDS = [
  'currentContextTokens',
  'currentEstimatedContextTokens',
  'currentContextSource',
  'currentContextUpdatedAt',
] as const;

const recordOf = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null;

function pick(from: Record<string, unknown>, fields: readonly string[]): Record<string, unknown> {
  return Object.fromEntries(fields.filter((field) => from[field] !== undefined).map((field) => [field, from[field]]));
}

/** `value` with its texts cut at `limit`, and without file contents written into it as `data:` addresses. */
function bounded(value: unknown, limit: number): unknown {
  if (typeof value === 'string') return value.startsWith('data:') ? '' : value.slice(0, limit);
  if (Array.isArray(value)) return value.map((entry) => bounded(entry, limit));
  const record = recordOf(value);
  if (!record) return value;
  return Object.fromEntries(Object.entries(record).map(([key, entry]) => [key, bounded(entry, limit)]));
}

/** A call still running, or a question still waiting: nothing of it is settled yet. */
function unsettledCall(item: TranscriptItem): boolean {
  if (item.kind !== 'tool' || item.stopped || item.imported) return false;
  if (item.completedCount !== undefined) return item.completedCount < (item.count ?? 1);
  return item.result === undefined && item.rawResult === undefined && !item.completedAt;
}

const live = (item: TranscriptItem): boolean =>
  item.streaming === true || item.steer !== undefined || item.room?.kind === 'typing';

/** The end of the transcript within its bounds; `cut` when rows above were left out. */
function storedItems(snapshot: Snapshot): { items: TranscriptItem[]; cut: boolean } {
  const source = Array.isArray(snapshot.items) ? snapshot.items : [];
  const items: TranscriptItem[] = [];
  let chars = 0;
  for (let index = source.length - 1; index >= 0; index -= 1) {
    const item = source[index];
    if (!item || live(item) || (snapshot.busy === true && unsettledCall(item))) continue;
    const kept = bounded(
      item,
      item.kind === 'tool' || item.kind === 'thought' ? MAX_TOOL_TEXT_CHARS : Number.POSITIVE_INFINITY
    ) as TranscriptItem;
    chars += JSON.stringify(kept).length;
    if (chars > MAX_TRANSCRIPT_CHARS || items.length >= MAX_ITEMS) return { items: items.reverse(), cut: true };
    items.push(kept);
  }
  return { items: items.reverse(), cut: false };
}

/** Null for a state with no row to show. */
export function storedSnapshot(snapshot: Snapshot): Snapshot | null {
  const { items, cut } = storedItems(snapshot);
  if (items.length === 0) return null;
  const older = cut || snapshot.transcriptHistory === 'older' || snapshot.transcriptHasOlder === true;
  const stats = recordOf(snapshot.stats);
  return {
    ...pick(snapshot, SNAPSHOT_FIELDS),
    ...(stats ? { stats: pick(stats, STATS_FIELDS) } : {}),
    items,
    transcriptHistory: older ? 'older' : 'held',
    ...(older ? { transcriptHasOlder: true } : {}),
  };
}

/** The list as it may come back: no agent's worker session, and the archived conversations after all others. */
export function storedRows(rows: readonly unknown[]): DesktopSessionSummary[] {
  const open: DesktopSessionSummary[] = [];
  const archived: DesktopSessionSummary[] = [];
  for (const raw of rows) {
    if (open.length >= MAX_ROWS) break;
    const row = cachedSessionRow(raw);
    if (row && !row.agentSession) (row.archived ? archived : open).push(row);
  }
  return [...open, ...archived].slice(0, MAX_ROWS);
}

/** Whether `sessionId` may be shown as the conversation left open. */
export const holdsOpen = (rows: readonly DesktopSessionSummary[], sessionId: string): boolean =>
  rows.some((row) => row.id === sessionId && !row.archived);

/** What was read back, checked again; null for anything that is not a stored view with something to show. */
export function readStoredView(value: unknown): StoredView | null {
  const record = recordOf(value);
  if (!record || !Array.isArray(record.rows)) return null;
  const rows = storedRows(record.rows);
  if (rows.length === 0) return null;
  const sessionId = typeof record.sessionId === 'string' ? record.sessionId : '';
  const source = holdsOpen(rows, sessionId) ? recordOf(record.snapshot) : null;
  const snapshot = source?.sessionId === sessionId ? storedSnapshot(source as Snapshot) : null;
  return { rows, sidebar: recordOf(record.sidebar) ?? {}, sessionId: snapshot ? sessionId : '', snapshot };
}

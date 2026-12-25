import { useSyncExternalStore } from 'react';
import {
  roomIdOfSession,
  roomMemberOfSession,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import type { DesktopSessionSummary } from '../shared/contract';

type ConversationRow = Pick<
  DesktopSessionSummary,
  | 'id'
  | 'archived'
  | 'agentSession'
  | 'agentHome'
  | 'classification'
  | 'leadWorking'
  | 'agentWorking'
  | 'working'
  | 'sourceType'
  | 'sourceName'
>;

export interface ConversationRuns {
  /** The conversations the Sessions list shows: no archived one, no agent's session, no bot chat or group room. */
  listed: ReadonlySet<string>;
  /** Those of them at work. */
  working: ReadonlySet<string>;
  /** The names of the schedules a session of theirs runs for now. */
  schedules: ReadonlySet<string>;
}

let runs: ConversationRuns = { listed: new Set(), working: new Set(), schedules: new Set() };
const listeners = new Set<() => void>();

const isListed = (row: ConversationRow) =>
  !row.archived &&
  !row.agentSession &&
  !row.agentHome &&
  !roomIdOfSession(row.id) &&
  !roomMemberOfSession(row.id) &&
  (row.classification === 'task' || row.classification === 'project');

/** The set held before while its members are the same. */
function kept(held: ReadonlySet<string>, ids: readonly string[]): ReadonlySet<string> {
  return ids.length === held.size && ids.every((id) => held.has(id)) ? held : new Set(ids);
}

/** Takes what a session catalog says of its conversations. */
export function publishConversationRuns(rows: readonly ConversationRow[]): void {
  const conversations = rows.filter(isListed);
  const listed = kept(
    runs.listed,
    conversations.map((row) => row.id)
  );
  const working = kept(
    runs.working,
    conversations.filter((row) => row.leadWorking === true || row.agentWorking === true).map((row) => row.id)
  );
  const started = rows.flatMap((row) =>
    row.working === true && row.sourceType === 'schedule' && row.sourceName ? [row.sourceName] : []
  );
  const schedules = kept(runs.schedules, [...new Set(started)]);
  if (listed === runs.listed && working === runs.working && schedules === runs.schedules) return;
  runs = { listed, working, schedules };
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

const read = () => runs;

export function useConversationRuns(): ConversationRuns {
  return useSyncExternalStore(subscribe, read, read);
}

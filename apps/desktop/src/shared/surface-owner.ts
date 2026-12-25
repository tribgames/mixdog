import type { DesktopAgentPoolRow, DesktopSessionSummary } from './contract';
import { agentHomeSessionId } from './core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { roomMemberOfSession, roomSessionId } from './core-src/runtime/agent/orchestrator/session/agent-room.mjs';

/** The ownership records a session's surfaces climb (the same the Browser
 *  Use approvals read, main/browser/approval-requester.ts): the agent pool
 *  for sub-agents, the catalog for a bot's task sessions. */
export type SurfaceOwnerSources = {
  sessions: readonly Pick<DesktopSessionSummary, 'id' | 'title' | 'taskAgent' | 'taskFrom'>[];
  pool: readonly Pick<DesktopAgentPoolRow, 'sessionId' | 'parentSessionId' | 'ownerSessionId' | 'title' | 'tag'>[];
};

const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : '');

/** `sessionId` and the conversations its surfaces belong to, nearest first:
 *  a sub-agent's spawn parents up to the session it works for (pool
 *  `ownerSessionId`), a room member's room log, a task session a bot made
 *  from its own chat → that bot's home. [sessionId] for anything else. */
export function surfaceOwnerChain(sessionId: string, sources: SurfaceOwnerSources): string[] {
  const chain = [sessionId];
  const add = (id: unknown) => {
    const clean = text(id);
    if (clean && !chain.includes(clean)) chain.push(clean);
  };
  let row = sources.pool.find((entry) => entry.sessionId === sessionId);
  while (row) {
    // A parent already on the chain closes a cycle: stop there, never loop.
    const parent = text(row.parentSessionId);
    const visited = chain.includes(parent);
    add(parent);
    const next = visited ? undefined : sources.pool.find((entry) => entry.sessionId === parent);
    if (!next) {
      add(row.ownerSessionId);
      break;
    }
    row = next;
  }
  const top = chain.at(-1) ?? sessionId;
  const member = roomMemberOfSession(top);
  if (member) add(roomSessionId(member.roomId));
  const task = sources.sessions.find((entry) => entry.id === top);
  if (task?.taskAgent && task.taskFrom === 'home') add(agentHomeSessionId(task.taskAgent));
  return chain;
}

/** The conversations over `sessionId`, whose windows may show its surfaces: its owner chain without itself. */
export const conversationsOver = (sessionId: string, sources: SurfaceOwnerSources): string[] =>
  surfaceOwnerChain(sessionId, sources).slice(1);

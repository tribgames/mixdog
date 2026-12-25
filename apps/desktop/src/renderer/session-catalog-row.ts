import { normalizeRoutineProvenance } from '../shared/core-src/runtime/agent/orchestrator/session/routine-result.mjs';
import type { DesktopAgentRoomSummary, DesktopSessionSummary } from '../shared/contract';
import { cleanIncomingTail } from '../shared/incoming-tail';

function text(value: unknown, limit: number): string {
  return typeof value === 'string' ? value.trim().slice(0, limit) : '';
}

export function finiteNumber(value: unknown, fallback = 0): number {
  const number = Number(value);
  return Number.isFinite(number) ? number : fallback;
}

/** A catalog row as a store may keep it: checked, without its live facts. */
export function cachedSessionRow(value: unknown): DesktopSessionSummary | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const row = value as Record<string, unknown>;
  const id = text(row.id, 256);
  if (!/^[A-Za-z0-9_-]+$/.test(id)) return null;
  const preview = text(row.preview, 1_024);
  const title = text(row.title, 1_024) || preview;
  const classification: DesktopSessionSummary['classification'] = row.classification === 'project' ? 'project' : 'task';
  const projectPath = text(row.projectPath, 32_768);
  const sourceType = row.sourceType === 'schedule' || row.sourceType === 'webhook' ? row.sourceType : undefined;
  const sourceName = text(row.sourceName, 1_024);
  const activityAt = finiteNumber(row.activityAt, Number.NaN);
  const createdAt = finiteNumber(row.createdAt, Number.NaN);
  const inheritedFrom = text(row.inheritedFromSessionId, 256);
  const agentHome = text(row.agentHome, 256);
  const taskAgent = text(row.taskAgent, 256);
  const agentRoom = cachedAgentRoom(row.agentRoom);
  const lastMessagePreview = text(row.lastMessagePreview, 1_024);
  const lastMessageRoutine = normalizeRoutineProvenance(row.lastMessageRoutine);
  const incomingTail = cleanIncomingTail(row.incomingTail);

  return {
    id,
    // What the sidebar hides a worker session by: without it the first paint lists every one of them.
    ...(row.agentSession === true ? { agentSession: true } : {}),
    preview,
    title,
    updatedAt: finiteNumber(row.updatedAt),
    ...(Number.isFinite(activityAt) ? { activityAt } : {}),
    messageCount: Math.max(0, Math.floor(finiteNumber(row.messageCount))),
    cwd: text(row.cwd, 32_768),
    classification,
    projectPath: projectPath || null,
    // Live-process facts are never durable startup truth. A stale cache must
    // not show a dead worker as still running.
    ...(row.archived === true ? { archived: true } : {}),
    ...(row.favorite === true ? { favorite: true } : {}),
    ...(sourceType ? { sourceType } : {}),
    ...(sourceName ? { sourceName } : {}),
    ...(Number.isFinite(createdAt) && createdAt > 0 ? { createdAt } : {}),
    ...(inheritedFrom ? { inheritedFromSessionId: inheritedFrom } : {}),
    ...(agentHome ? { agentHome } : {}),
    ...(agentHome && row.agentDeleted === true ? { agentDeleted: true } : {}),
    ...(taskAgent ? { taskAgent } : {}),
    ...(agentRoom ? { agentRoom } : {}),
    ...(lastMessagePreview ? { lastMessagePreview } : {}),
    ...(lastMessagePreview && lastMessageRoutine ? { lastMessageRoutine } : {}),
    ...(incomingTail ? { incomingTail } : {}),
  };
}

/** A group room's catalog stamp, without its live `running` flag. */
function cachedAgentRoom(value: unknown): DesktopAgentRoomSummary | null {
  if (!value || typeof value !== 'object') return null;
  const room = value as Record<string, unknown>;
  const id = text(room.id, 64);
  const name = text(room.name, 256);
  const members = Array.isArray(room.members)
    ? room.members.filter((member): member is string => typeof member === 'string').slice(0, 6)
    : [];
  if (!id || !name || !members.length) return null;
  const lastSpeaker = text(room.lastSpeaker, 256);
  return {
    id,
    name,
    members,
    maxRounds: Math.floor(finiteNumber(room.maxRounds, 3)),
    maxMessages: Math.floor(finiteNumber(room.maxMessages, 8)),
    shareTools: room.shareTools === true,
    ...(lastSpeaker ? { lastSpeaker } : {}),
  };
}

import {
  roomMemberOfSession,
  roomSessionId,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import type { TranscriptItem } from './desktop-types';

/** Who sent a user-kind row that is not the reader's own: another session, or a bot (`agentId`). */
export interface MessageSender {
  agentId: string;
  /** The conversation it was sent from: for a bot speaking in a room, the room; '' when the row does not tell. */
  sessionId: string;
  /** The session's title or the bot's name as it was then; '' when the row does not tell. */
  name: string;
}

const text = (value: unknown): string => (typeof value === 'string' ? value.trim() : '');

/** null: the reader's own message, or a row of another kind. */
export function messageSenderOf(item: TranscriptItem | undefined): MessageSender | null {
  if (item?.kind !== 'user') return null;
  const agentId = text(item.fromAgent);
  const from = text(item.fromSession) || text(item.room?.fromSession);
  const seat = roomMemberOfSession(from);
  const sessionId = seat ? roomSessionId(seat.roomId) : from;
  if (!agentId && !sessionId && item.sender !== 'lead') return null;
  // A room line stored before it carried the title names every session "Lead".
  const inRoom = text(item.room?.fromName);
  const name = text(item.fromName) || (!agentId && inRoom === 'Lead' ? '' : inRoom);
  return { agentId, sessionId, name };
}

import type { DesktopSubmitOptions } from '../shared/contract';
import { isComposerNewlineChord } from './renderer-logic.mjs';
import { recognisedAgentRoomSlash, recognisedSlashSpan } from './slash-commands';

/** The submission runs `typed` (already trimmed) as a slash command, at once or refused, never held for a turn's end.
 *  `plainText`: a bot's chat, which recognises only its own few commands. */
export function submitsAsSlashCommand(typed: string, plainText: boolean): boolean {
  return plainText ? recognisedAgentRoomSlash(typed) : recognisedSlashSpan(typed) !== null;
}

/** How a message sent while a turn runs goes: into that turn ("Insert now"), or held and run as the next turn once it
 *  ends ("Run after this task"). */
export type SendWay = 'now' | 'later';

/** The send disc offers "Run after this task" for one message (its menu of both ways, or Ctrl+Enter) only
 *  while a turn runs and the draft has something to send. A group room's message goes to its members, not into a
 *  queue. */
export function sendWayOffered({
  turnBusy,
  turnRunning,
  sendable,
  stopOnly,
  voiceSend,
  room,
}: {
  turnBusy: boolean;
  /** The session names the turn that runs (what a held message waits for). */
  turnRunning: boolean;
  sendable: boolean;
  stopOnly: boolean;
  voiceSend: boolean;
  room: boolean;
}): boolean {
  return turnBusy && turnRunning && sendable && !stopOnly && !voiceSend && !room;
}

/** What an Enter press does: break the line, or send. Plain Enter sends into the running turn; while "Run after this
 *  task" is offered, Ctrl+Enter sends that one message after the turn instead. Otherwise every modified Enter breaks
 *  the line. */
export function composerEnterAction(
  chord: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean; altKey: boolean },
  offered: boolean
): 'newline' | SendWay {
  if (offered && chord.ctrlKey && !chord.shiftKey && !chord.metaKey && !chord.altKey) return 'later';
  if (isComposerNewlineChord({ key: 'Enter', ...chord })) return 'newline';
  return 'now';
}

/** The submit options a way adds: the core holds a prompt queued at `later` priority for the running turn's end. */
export function sendWayOptions(way: SendWay, turnBusy: boolean): Pick<DesktopSubmitOptions, 'priority'> {
  return way === 'later' && turnBusy ? { priority: 'later' } : {};
}

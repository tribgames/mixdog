import type { DesktopSubmitOptions } from '../shared/contract';
import { isComposerNewlineChord } from './renderer-logic.mjs';

/** How a message sent while a turn runs goes: into that turn ("Insert now"), or held and run as the next turn once it
 *  ends ("Run after this task"). */
export type SendWay = 'now' | 'later';

/** What Enter sends with: "Run after this task" while the turn it was picked in still runs, then "Insert now" again. */
export function sendWayOf(laterTurnId: string, turnId: string): SendWay {
  return turnId && laterTurnId === turnId ? 'later' : 'now';
}

/** The send disc offers the two ways (the pill with its chevron) only while a turn runs and the draft has something
 *  to send. A group room's message goes to its members, not into a queue. */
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

/** What an Enter press does: break the line, or send one of the two ways. While the ways are offered, plain Enter sends
 *  the picked way and Ctrl+Enter the other one, for that message alone; otherwise every modified Enter breaks the line. */
export function composerEnterAction(
  chord: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean; altKey: boolean },
  way: SendWay,
  offered: boolean
): 'newline' | SendWay {
  if (offered && chord.ctrlKey && !chord.shiftKey && !chord.metaKey && !chord.altKey)
    return way === 'later' ? 'now' : 'later';
  if (isComposerNewlineChord({ key: 'Enter', ...chord })) return 'newline';
  return offered ? way : 'now';
}

/** The submit options a way adds: the core holds a prompt queued at `later` priority for the running turn's end. */
export function sendWayOptions(way: SendWay, turnBusy: boolean): Pick<DesktopSubmitOptions, 'priority'> {
  return way === 'later' && turnBusy ? { priority: 'later' } : {};
}

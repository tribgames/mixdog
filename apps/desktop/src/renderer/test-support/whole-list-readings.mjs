// The readings of a transcript as they were made before they were carried on from one list to the next: each reads the
// whole list it is given. The carried ones are compared with these (transcript-carried-readings.test.mjs).
import { historyPositionOf } from '../../../../../packages/protocol-client/src/rows.ts';
import { agentIdOfHomeSession } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { agentReplyUnfinished, routineReplyIsQuiet } from '../agent-chat-place.ts';
import { toolCallsOf } from '../ask-user-record.tsx';
import { createTurnIndexer } from '../conversation-turn-index.ts';
import { isUndoTarget } from '../message-undo.tsx';
import { asRecord } from '../text-format.ts';
import { isThreadDivider } from '../transcript-primitives.tsx';
import { desktopToolDisplayIdentity, flattenedToolActivityItems } from '../transcript-tool-core.ts';
import { toolActivityResultValue } from '../transcript-tool-result.ts';
import { workerOpenOf } from '../visualize-card-model.ts';

const positive = (value) => (typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0);

export function wholeTurnLoopEnds(items, live) {
  const settled = new Map();
  const ends = [];
  for (const item of items) {
    const startedAt = positive(item.loopStartedAt);
    if (!startedAt) continue;
    if (item.kind === 'turndone') ends.push(item);
    const settledAt = positive(item.loopSettledAt);
    if (settledAt && (item.kind === 'turndone' || item.kind === 'loopdone')) settled.set(startedAt, settledAt);
  }
  const byId = new Map();
  ends.forEach((end, index) => {
    if (!end.id) return;
    const startedAt = positive(end.loopStartedAt);
    const settledAt = settled.get(startedAt);
    const open = live.open?.startedAt === startedAt && settledAt === undefined ? live.open : null;
    const followed = ends.slice(index + 1).some((later) => positive(later.loopStartedAt) === startedAt);
    const continues =
      followed || live.runningStartedAt === startedAt || Boolean(open && open.agents + open.shells === 0);
    byId.set(String(end.id), {
      continues,
      ...(settledAt === undefined ? {} : { settledAt }),
      waiting: open && !continues ? { shell: open.shells, agent: open.agents } : null,
    });
  });
  return byId;
}

const callIds = (rows) =>
  rows.flatMap((row) =>
    row._tag === 'ToolActivity'
      ? flattenedToolActivityItems(row.items).map((call) => String(call.rowId ?? call.id))
      : []
  );

function withdrawn(row, rows) {
  if (row._tag !== 'ToolActivity') return false;
  if (!flattenedToolActivityItems(row.items).every((call) => call.provisional === true)) return false;
  const shown = new Set(callIds(rows));
  return !callIds([row]).some((id) => shown.has(id));
}

function leavesEased(previous, at, rows, gone, followed) {
  const row = previous[at];
  if (row?._tag === 'UserMessage') return Boolean(row.item.steer);
  if (row?._tag === 'BandRest') return !followed;
  if (row?._tag === 'Thinking') return !followed || (!row.active && rows.at(-1)._tag !== 'BandRest');
  if (row && withdrawn(row, rows)) return true;
  const next = previous[at + 1];
  return row?._tag === 'TurnGap' && next?._tag === 'UserMessage' && Boolean(next.item.steer) && gone(next.key);
}

function nextLeaving(previous, rows, leaving) {
  const keys = new Set(rows.map((row) => row.key));
  const goneKey = (key) => !keys.has(key);
  const followed = rows.length > 0 && !previous.some((row) => row.key === rows.at(-1).key);
  const next = new Map(
    [...leaving].filter(([key, { row }]) => !keys.has(key) && !(followed && row._tag === 'Thinking' && row.active))
  );
  for (const [at, row] of previous.entries()) {
    if (keys.has(row.key) || !leavesEased(previous, at, rows, goneKey, followed)) continue;
    const under = [];
    for (let above = at - 1; above >= 0; above -= 1) {
      const key = previous[above]?.key;
      under.push(key);
      if (keys.has(key)) break;
    }
    next.set(row.key, { row, under });
  }
  return next;
}

/** `useLeavingRows` as a state of its own. */
export function wholeLeavingRows() {
  let state = null;
  return {
    show(rows, sessionKey) {
      if (!state) state = { rows, sessionKey, leaving: new Map() };
      else if (state.rows !== rows || state.sessionKey !== sessionKey) {
        const leaving = state.sessionKey === sessionKey ? nextLeaving(state.rows, rows, state.leaving) : new Map();
        state = { rows, sessionKey, leaving };
      }
    },
    leave: (key) => state.leaving.delete(key),
    drawn() {
      const out = [...state.rows];
      for (const [, { row, under }] of state.leaving) {
        if (under.length === 0) {
          out.unshift(row);
          continue;
        }
        const at = under.map((above) => out.findIndex((other) => other.key === above)).find((index) => index >= 0);
        if (at !== undefined) out.splice(at + 1, 0, row);
      }
      return { rows: out, leaving: [...state.leaving.keys()] };
    },
  };
}

export function wholeArrivals(committed, rows, sessionKey) {
  const lastPlaces = new Map(rows.map((row, at) => [row.key, at]));
  if (committed.sessionKey !== sessionKey || committed.rows === rows) return [];
  let first = -1;
  for (const row of committed.rows) {
    first = lastPlaces.get(row.key) ?? -1;
    if (first >= 0) break;
  }
  if (first < 0) return [];
  const known = new Set(committed.rows.map((row) => row.key));
  const arrived = new Set();
  for (let at = first + 1; at < rows.length; at += 1) {
    const row = rows[at];
    if (known.has(row.key)) continue;
    if (row._tag === 'TurnGap') {
      const next = rows[at + 1];
      const prompt = next?._tag === 'UserMessage' && Boolean(next.item.steer) && !known.has(next.key);
      if (!prompt && (next?._tag !== 'AssistantPart' || !isThreadDivider(next.item))) continue;
      if (
        !prompt &&
        at === rows.length - 2 &&
        committed.rows.at(-1)?._tag === 'Thinking' &&
        committed.rows.at(-2)?._tag === 'TurnGap'
      )
        continue;
    }
    arrived.add(row.key);
  }
  return [...arrived];
}

export function wholeWorkerOpens(toolItems, items) {
  const text = (value) => (typeof value === 'string' ? value : '');
  const launches = (call, opener) => {
    const turnId = text(call.turnId);
    if (!opener.launchCallId) return Boolean(opener.ownerTurnId) && turnId === opener.ownerTurnId;
    return (
      text(call.callId) === opener.launchCallId && (!opener.ownerTurnId || !turnId || turnId === opener.ownerTurnId)
    );
  };
  const calls = flattenedToolActivityItems(toolItems);
  const opens = items.filter((item) => {
    const opener = workerOpenOf(item);
    return opener !== null && calls.some((call) => launches(call, opener));
  });
  return opens.length ? [...toolItems, ...opens] : toolItems;
}

export function wholeComposerMessages(settledItems) {
  const rows = [];
  for (let index = settledItems.length - 1; index >= 0 && rows.length < 20; index -= 1) {
    const item = settledItems[index];
    if (!item || !isUndoTarget(item)) continue;
    const text = String(item.text || '').trim();
    const position = historyPositionOf(item);
    if (!text || !position) continue;
    rows.push({ id: position, text });
  }
  return rows.reverse();
}

export function wholeRunTurnKey(rows, turnKey) {
  let key = turnKey;
  for (let index = rows.length - 1; index > 0; index -= 1) {
    const row = rows[index];
    if (row.turnKey !== key || row._tag !== 'UserMessage') continue;
    if (!row.item.steered) break;
    const before = rows.findLast((other, at) => at < index && other.turnKey !== key);
    if (!before) break;
    key = before.turnKey;
  }
  return key;
}

export function wholePromptAtRow(prompts, rowIndex, liveEnd) {
  let found = -1;
  let first = -1;
  for (let index = 0; index < prompts.length; index += 1) {
    const row = prompts[index].rowIndex;
    if (row < 0) continue;
    if (first < 0) first = index;
    if (row > rowIndex) break;
    found = index;
  }
  if (first < 0) return liveEnd ? prompts.length - 1 : -1;
  return found >= 0 ? found : Math.max(0, first - 1);
}

export const wholeRowOfPrompt = (rows, prompt) =>
  rows.findIndex(
    (entry) =>
      entry._tag === 'UserMessage' &&
      (String(entry.key) === prompt.key ||
        (prompt.position !== undefined && historyPositionOf(entry.item) === prompt.position))
  );

function sessionCallsOf(items) {
  const calls = [];
  for (const item of items) {
    for (const member of toolCallsOf(item)) {
      if (member.kind !== 'tool') continue;
      const identity = desktopToolDisplayIdentity(member.name, member.args);
      const args = asRecord(identity.args);
      if (identity.name === 'session' && args) calls.push({ member, args });
    }
  }
  return calls;
}

function itemHandoffs(item) {
  const handoffs = [];
  for (const { member, args } of sessionCallsOf([item])) {
    const result = asRecord(toolActivityResultValue(member));
    if (member.isError || result?.reportsBack === false) continue;
    const id = String(member.id ?? handoffs.length);
    const sessionId = typeof args.session_id === 'string' ? args.session_id.trim() : '';
    if (args.action === 'send' && sessionId && result?.accepted === true) {
      const sendId = typeof result.sendId === 'string' ? result.sendId : '';
      handoffs.push({ id, sessionId, sendId, agentId: agentIdOfHomeSession(sessionId), name: '', created: false });
    }
    const created = typeof result?.session_id === 'string' ? result.session_id : '';
    if (args.action === 'create' && args.notify !== false && created) {
      const name = typeof result?.title === 'string' ? result.title : '';
      handoffs.push({ id, sessionId: created, sendId: '', agentId: '', name, created: true });
    }
  }
  return handoffs;
}

const handoffsOf = (items) => items.flatMap(itemHandoffs);

const TASK_REPORT_ENDED = new Set(['completed', 'failed', 'cancelled']);

function progressLineOf(record) {
  const line = typeof record.line === 'string' && record.line ? record.line : record.summary;
  return typeof line === 'string' ? line.trim() : '';
}

function reportEnds(record) {
  if (record?.kind !== 'task' || typeof record.sessionId !== 'string') return null;
  const status = String(record.status);
  if (!TASK_REPORT_ENDED.has(status)) return null;
  const sendIds = [record.sendId, ...(Array.isArray(record.sendIds) ? record.sendIds : [])].filter(
    (id) => typeof id === 'string' && id !== ''
  );
  return { sessionId: record.sessionId, status, sendIds };
}

function noteEnds(ends, sessionId, end, sendIds, overwrite) {
  const session = ends.get(sessionId) ?? { sendStatuses: new Map() };
  if (overwrite || !session.latest) session.latest = end;
  if (!sendIds.length && (overwrite || !session.uncorrelated)) session.uncorrelated = end;
  for (const id of sendIds) {
    if (overwrite || !session.sendStatuses.has(id)) session.sendStatuses.set(id, end);
  }
  ends.set(sessionId, session);
}

function resolvedEnd(answered, after, sessionId, sendId) {
  if (sendId) {
    const matched = answered.get(sessionId)?.sendStatuses.get(sendId);
    if (matched) return matched;
  }
  const later = after.get(sessionId);
  if (!later) return undefined;
  if (later.uncorrelated) return later.uncorrelated;
  return !sendId ? later.latest : undefined;
}

const episodeKey = (sessionId, end) => (end ? `${sessionId}:${end.place}` : sessionId);

function walkHandoffs(places, placeRows) {
  const taskReport = (row) => (row._tag === 'AssistantPart' ? asRecord(row.item.routine) : null);
  const answered = new Map();
  for (let place = 0; place < places.length; place += 1) {
    const row = placeRows[place];
    if (row._tag !== 'AssistantPart') continue;
    const ends = reportEnds(taskReport(row));
    if (ends?.sendIds.length) noteEnds(answered, ends.sessionId, { status: ends.status, place }, ends.sendIds, false);
  }
  const after = new Map();
  const progress = new Map();
  const episodeWaitSeen = new Set();
  const hiddenReports = new Set();
  const waitEnded = new Map();
  const waitPrompts = new Set();
  const lineSessions = new Set();
  const rounds = new Map();
  for (let place = places.length - 1; place >= 0; place -= 1) {
    const at = places[place];
    const row = placeRows[place];
    if (row._tag === 'AssistantPart') {
      const record = taskReport(row);
      if (record?.kind !== 'task') continue;
      const sessionId = typeof record.sessionId === 'string' ? record.sessionId : '';
      const status = String(record.status);
      const line = status === 'working' ? progressLineOf(record) : '';
      if (line && sessionId && !progress.has(sessionId)) progress.set(sessionId, line);
      if (status === 'blocked' && sessionId) {
        const sendId = typeof record.sendId === 'string' ? record.sendId : '';
        const ended = resolvedEnd(answered, after, sessionId, sendId);
        const key = episodeKey(sessionId, ended);
        if (episodeWaitSeen.has(key)) {
          hiddenReports.add(at);
        } else {
          episodeWaitSeen.add(key);
          if (ended) waitEnded.set(at, ended.status);
          if (!lineSessions.has(sessionId)) {
            lineSessions.add(sessionId);
            waitPrompts.add(at);
          }
        }
      } else if (!TASK_REPORT_ENDED.has(status)) {
        hiddenReports.add(at);
      }
      const ends = reportEnds(record);
      if (ends) noteEnds(after, ends.sessionId, { status: ends.status, place }, ends.sendIds, true);
      continue;
    }
    if (row._tag !== 'ToolActivity') continue;
    const items = [];
    for (const handoff of handoffsOf(row.items)) {
      const ended = resolvedEnd(answered, after, handoff.sessionId, handoff.sendId);
      if (episodeWaitSeen.has(episodeKey(handoff.sessionId, ended))) continue;
      if (ended) {
        items.push({ ...handoff, ended: ended.status });
      } else {
        const line = progress.get(handoff.sessionId);
        items.push(line ? { ...handoff, progress: line } : handoff);
      }
    }
    if (!items.length) continue;
    for (let i = items.length - 1; i >= 0; i -= 1) {
      if (lineSessions.has(items[i].sessionId)) continue;
      lineSessions.add(items[i].sessionId);
      items[i] = { ...items[i], prompt: true };
    }
    const turn = rounds.get(row.turnKey) ?? [];
    turn.push([at, items]);
    rounds.set(row.turnKey, turn);
  }
  for (const turn of rounds.values()) turn.reverse();
  return { rounds, hiddenReports, waitEnded, waitPrompts };
}

function handoffAnchor(rows, turnOf, turnKey) {
  const turn = turnOf(rows, turnKey);
  if (!turn) return undefined;
  let band;
  for (let place = turn.liveRows.length - 1; place >= 0; place -= 1) {
    const at = turn.liveRows[place];
    const row = rows[at];
    if (row._tag === 'Thinking') band ??= at;
    else if (row._tag === 'AssistantPart' && row.item.kind === 'assistant') return at;
  }
  if (band !== undefined) return band;
  for (let place = turn.replyRows.length - 1; place >= 0; place -= 1) {
    const at = turn.replyRows[place];
    const row = rows[at];
    if (row._tag !== 'AssistantPart' || row.live) continue;
    if (!agentReplyUnfinished(row.live, row.item) && !routineReplyIsQuiet(row.item)) return at;
  }
  return undefined;
}

/** What the hand-offs of `rows` paint: the lines by row, the reports that paint nothing, the ended waits, the waits that
 *  carry a question card. */
export function wholeHandoffs(rows) {
  const { turnOf } = createTurnIndexer();
  const places = rows.flatMap((row, at) => {
    const handsOff = row._tag === 'ToolActivity' && handoffsOf(row.items).length > 0;
    const reports =
      row._tag === 'AssistantPart' && row.item.kind === 'notice' && asRecord(row.item.routine)?.kind === 'task';
    return handsOff || reports ? [at] : [];
  });
  const walk = walkHandoffs(
    places,
    places.map((at) => rows[at])
  );
  const lines = new Map();
  for (const [turnKey, rounds] of walk.rounds) {
    const anchor = handoffAnchor(rows, turnOf, turnKey);
    if (anchor === undefined) for (const [at, open] of rounds) lines.set(at, open);
    else
      lines.set(
        anchor,
        rounds.flatMap(([, open]) => open)
      );
  }
  return { lines, ...walk };
}

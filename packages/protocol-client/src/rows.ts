import type { Json } from './api.ts';
import { asObj, isObj } from './obj.ts';
import type { Obj } from './obj.ts';
import { CORE_CUT_FIELDS, cutOutputStatsOf, paddedToWholeLines, textDigest } from './rows/cut-output.ts';
import * as node from './rows/index.mjs';
import type { AggregateCall, AggregateHeader } from './rows/index.mjs';
import { StartedTasks } from './rows/started-tasks.ts';

const FINISHED = new Set(['completed', 'failed', 'declined', 'interrupted']);

/** The tool rows a live turn built (`ToolRun.live`): `mergeToolRows` reads this, and no row carries it. */
const liveRows = new WeakSet<Obj>();
/** The live tool rows whose card the turn's Stop ended (`meta.status` `interrupted`): their aggregate is finalized as cancelled
 * (`finalizeOpenCards(…, { cancelled })`, tool-card-results.mjs:88-97). No row carries it. */
const stoppedRows = new WeakSet<Obj>();

const text = (v: unknown): string => (typeof v === 'string' ? v : '');
const finite = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const present = <K extends string>(key: K, v: unknown): { [P in K]?: Json } =>
  typeof v === 'string' && v ? ({ [key]: v } as { [P in K]?: Json }) : {};

/** `transcriptRouteMetadataFields`: the route a user or assistant row was produced on. */
function routeFields(m: Obj): Obj {
  return {
    ...present('modelId', m.modelId),
    ...present('model', m.model),
    ...present('provider', m.provider),
    ...present('agent', m.agent),
  };
}
const atField = (m: Obj): Obj => (finite(m.at) ? { at: m.at } : {});

/** Stored history positions are not display ids or serialized row attributes. An aggregate has a different edge in each direction. */
const positions = new WeakMap<object, { before: string | undefined; after: string | undefined }>();
/** A card made of rows stands where they do, read when asked: a row it was made from may take its record's position after
 *  the card was made (`heldInPlace`), and the card is then not made again. */
const cardEdges = new WeakMap<object, { first: object; last: object }>();
export function historyPositionOf(row: unknown, direction: 'before' | 'after' = 'before'): string | undefined {
  if (!row || typeof row !== 'object') return undefined;
  const own = positions.get(row);
  if (own) return own[direction];
  const edges = cardEdges.get(row);
  if (!edges) return undefined;
  return historyPositionOf(direction === 'before' ? edges.first : edges.last, direction);
}
const standsAt = <T extends object>(card: T, first: object, last: object): T => {
  cardEdges.set(card, { first, last });
  return card;
};
/** The stored records the transcript draws nothing for (a hidden tool call), by the row merged right after them. */
const hiddenBefore = new WeakMap<object, readonly string[]>();
/** Those with no row merged after them, by the last row merged before them. */
const hiddenAfter = new WeakMap<object, readonly string[]>();
const NO_POSITIONS: readonly string[] = [];
/** The positions of the stored records the transcript draws nothing for right before `row`, or inside the card `row`
 *  is: a reader put at one of them stands at `row`. */
export function hiddenPositionsBefore(row: unknown): readonly string[] {
  if (!row || typeof row !== 'object') return NO_POSITIONS;
  const own = hiddenBefore.get(row);
  if (own) return own;
  const edges = cardEdges.get(row);
  return edges ? hiddenPositionsBefore(edges.first) : NO_POSITIONS;
}
/** The positions of the stored records the transcript draws nothing for after `row`, the last row of its list: no row
 *  stands for them, and a reader put at one of them stands at the list's end. */
export function hiddenPositionsAfter(row: unknown): readonly string[] {
  if (!row || typeof row !== 'object') return NO_POSITIONS;
  return hiddenAfter.get(row) ?? NO_POSITIONS;
}
export function setHistoryPositions<T extends object>(
  row: T,
  before: string | undefined,
  after: string | undefined
): T {
  if (before !== undefined || after !== undefined) positions.set(row, { before, after });
  return row;
}

/** Two values folded from the core hold the same JSON. */
function sameJson(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    for (let at = 0; at < a.length; at += 1) if (!sameJson(a[at], b[at])) return false;
    return true;
  }
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  let keys = 0;
  for (const key in left) {
    if (!Object.hasOwn(left, key)) continue;
    keys += 1;
    if (!Object.hasOwn(right, key) || !sameJson(left[key], right[key])) return false;
  }
  for (const key in right) if (Object.hasOwn(right, key)) keys -= 1;
  return keys === 0;
}

/** `held`, a row the fold holds for what `told` shows (the same record and id, folded again from a later frame), when the two
 *  are the same row: then the fold holds `held` in its place, and it and every reader keep one row where a reader that keeps
 *  the row it has, as the desktop does, would otherwise keep a second. A row shown before its record was stored has no
 *  position yet: it takes the record's. Null when they differ. */
export function heldInPlace(told: Obj, held: Obj): Obj | null {
  if (told.kind === 'thought') keepWholeThought(told, held);
  if (liveRows.has(told) !== liveRows.has(held) || stoppedRows.has(told) !== stoppedRows.has(held)) return null;
  const at = positions.get(told);
  const was = positions.get(held);
  if (was && (was.before !== at?.before || was.after !== at?.after)) return null;
  if (!sameJson(told, held)) return null;
  if (at && !was) positions.set(held, at);
  return held;
}

/** `told`, a thought the core cut for this client, takes the whole text `held` has of it when that is the text the core cut:
 *  a client that followed the thought as it streamed reads nothing again, and shows no less of it once its record comes. A
 *  text the core stored otherwise (a value redacted) is never brought back. */
export function keepWholeThought(told: Obj, held: { readonly text?: unknown }): void {
  const whole = text(held.text);
  if (told.remoteOutputDigest === undefined || told.remoteOutputDigest !== textDigest(whole)) return;
  told.text = whole;
  delete told.remoteOutputTruncated;
  delete told.remoteOutputOnRequest;
  delete told.remoteOutputDigest;
}

/** One `ThreadItem` as its transcript row; `null` for an item that has none (thinking its provider told no word of). A control
 * tool's or a task wait's row is one the merge draws nothing for (`isTranscriptHiddenToolRow`), so the record's position stands
 * with the row merged after it. */
export function rowOf(item: Obj): Obj | null {
  const m = asObj(item.meta);
  const row = item.type === 'roomRow' ? roomRowItem(item, m) : rowBody(item, m);
  if (row === null) return null;
  if (item.type !== 'roomRow') {
    const { [DIVIDERS_AFTER]: _dividers, historyPosition: _position, ...ext } = extOf(item, m);
    if (item.type === 'toolCall') delete ext.toolMeta; // toolRow validates both typed and legacy metadata
    Object.assign(row, ext);
    if (row.turnId === undefined) {
      const turnId = text(m.turnId) || text(item.turnId);
      if (turnId) row.turnId = turnId;
    }
  }
  const position = text(asObj(m.ext).historyPosition) || undefined;
  return setHistoryPositions(row, position, position);
}

/** The `ext` member a history page's row carries the compaction dividers shown after it under (the core's `DIVIDERS_AFTER`,
 * reads.rs): the items of each divider, which a page cannot list as rows of its own (a page cursor names a stored row). */
const DIVIDERS_AFTER = 'dividersAfter';

/** A history page's item as its rows: its own row, then the rows of the compaction dividers that follow it. */
export function rowsOf(item: Obj): Obj[] {
  const after = asObj(asObj(item.meta).ext)[DIVIDERS_AFTER];
  const dividers = Array.isArray(after)
    ? after.map((divider) => rowOf(asObj(divider))).filter((row): row is Obj => row !== null)
    : [];
  return [...itemRows(item), ...dividers];
}

/** One completion of a woken batch: where its text lies in the row's joined text, and what the batch recorded of its job. */
interface BatchEntry {
  start: number;
  end: number;
  execution: Obj;
}

const escapeField = (value: string): string =>
  value.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');

/** The completions of a turn input row, located in its text. A row the core wrote for a batch carries them as data
 * (`details.completions`, UTF-16 offsets into the text): nothing is cut by its content. A row stored before that data existed has
 * only `details.consumedExecutionIds`, one id per queued entry in order, and an entry's text is its `<task-notification>` envelope
 * whose first field is its own `<task-id>`: entry k starts at the first line after entry k-1's start that opens an envelope naming
 * id k, and the last entry ends with the text. The envelope writers do not escape a result, so a result may quote envelopes; the
 * only cut that can then be wrong is a result quoting the envelope of the very next completion (same task id) before that
 * completion's own envelope. A row whose ids cannot all be found (an entry that named none, or an execution id other than its
 * envelope's task id, as `restart:` ids are) is not split: it stays the one card it always was. */
export function batchEntries(content: string, details: Obj): BatchEntry[] {
  if (Array.isArray(details.completions) && details.completions.length > 0) {
    return details.completions.map((entry) => {
      const one = asObj(entry);
      const execution: Obj = {
        ...present('id', one.executionId),
        ...present('surface', one.surface),
        ...present('status', one.status),
      };
      return { start: Number(one.start), end: Number(one.end), execution };
    });
  }
  const ids = Array.isArray(details.consumedExecutionIds) ? details.consumedExecutionIds : [];
  if (ids.length < 2 || ids.some((id) => typeof id !== 'string' || !id)) return [];
  const starts: number[] = [];
  let from = 0;
  for (const [at, id] of (ids as string[]).entries()) {
    const opening = `<task-notification>\n<task-id>${escapeField(id)}</task-id>\n`;
    let found: number;
    if (at === 0) found = content.startsWith(opening) ? 0 : -1;
    else {
      const next = content.indexOf(`\n${opening}`, from);
      found = next < 0 ? -1 : next + 1;
    }
    if (found < 0) return [];
    starts.push(found);
    from = found + 1;
  }
  return starts.map((start, at) => {
    const end = at === starts.length - 1 ? content.length : (starts[at + 1] as number) - 1;
    return {
      start,
      end,
      execution: envelopeExecution(content.slice(start, end)) ?? {},
    };
  });
}

/** `parseTaskNotification`'s outer fields (task id, status, surface) of one envelope; null when it has none of a task's. */
function envelopeExecution(envelope: string): Obj | null {
  const head = envelope.split('\n<result>\n')[0] ?? '';
  const field = (name: string) =>
    new RegExp(`^<${name}>([^<]*)</${name}>$`, 'm')
      .exec(head)?.[1]
      ?.replaceAll('&lt;', '<')
      .replaceAll('&gt;', '>')
      .replaceAll('&amp;', '&') ?? '';
  const id = field('task-id');
  const summary = field('summary');
  // A check-in's envelope says `running`; its delivery's status is `check-in` (mixdog-tools `CHECK_IN_STATUS`).
  const status =
    field('status') === 'running' && summary.startsWith('Check-in, not a completion: ') ? 'check-in' : field('status');
  if (!id || !summary || !/^(completed|failed|cancelled|check-in)$/.test(status)) return null;
  let surface: string;
  if (summary.startsWith('Agent "')) surface = 'agent';
  else if (summary.startsWith('Shell task ') || status === 'check-in') surface = 'shell';
  else surface = /^(\S+) task /.exec(summary)?.[1] || 'tool';
  return { id, status, surface };
}

type ImportedTool = { name: string; count: number };

function clipImportedToolName(name: string, codePoints: boolean): string {
  if (codePoints) {
    const chars = Array.from(name);
    return chars.length > 40 ? `${chars.slice(0, 39).join('')}…` : name;
  }
  if (name.length <= 40) return name;
  // A UTF-16 cut between surrogates is serialized by the Rust importer as U+FFFD.
  return `${name.slice(0, 39).replace(/[\uD800-\uDBFF]$/, '\uFFFD')}…`;
}

/** The canonical marker written by the importers. The Rust importer clips names by UTF-16, the older importer by code point. */
function importedToolLine(tools: ImportedTool[], codePoints: boolean): string {
  const suffix = (remaining: number) => (remaining > 0 ? `, +${remaining} more` : '');
  let body = '';
  let shown = 0;
  for (const { name, count } of tools) {
    const display = clipImportedToolName(name, codePoints);
    const next = `${shown ? `${body}, ` : ''}${display} ×${count}`;
    if (shown && `[ran tools: ${next}${suffix(tools.length - shown - 1)}]`.length > 400) break;
    body = next;
    shown++;
  }
  return `[ran tools: ${body}${suffix(tools.length - shown)}]`;
}

function importedRun(
  run: Obj,
  content: string,
  cursor: number
): { start: number; end: number; calls: ImportedTool[] } | undefined {
  const { start, end, tools } = run;
  if (
    !finite(start) ||
    !finite(end) ||
    !Number.isInteger(start) ||
    !Number.isInteger(end) ||
    start < cursor ||
    end <= start ||
    end > content.length
  )
    return undefined;
  if (
    !Array.isArray(tools) ||
    !tools.length ||
    !tools.every((tool) => {
      const { name, count } = asObj(tool);
      return typeof name === 'string' && finite(count) && Number.isInteger(count) && count > 0;
    })
  )
    return undefined;
  const calls = tools as ImportedTool[];
  const line = content.slice(start, end);
  if (line !== importedToolLine(calls, true) && line !== importedToolLine(calls, false)) return undefined;
  return { start, end, calls };
}

function importedAssistantRows(item: Obj, m: Obj): Obj[] | undefined {
  if (typeof item.text !== 'string' || !Array.isArray(item.importedToolRuns) || !item.importedToolRuns.length)
    return undefined;
  const content = item.text;
  const assistant = rowOf(item);
  if (!assistant) return undefined;
  const baseId: Json = assistant.id ?? null;
  const rows: Obj[] = [];
  // The core uses `:<n>` for other items attached to this same stored message.
  const nextId = (): Json => (rows.length === 0 ? baseId : `${String(baseId)}:import:${rows.length}`);
  const pushText = (raw: string) => {
    const prose = raw.trim();
    if (prose) rows.push({ ...assistant, id: nextId(), text: prose });
  };
  let cursor = 0;
  for (const entry of item.importedToolRuns) {
    const run = importedRun(asObj(entry), content, cursor);
    if (!run) continue;
    const { start, end, calls } = run;
    pushText(content.slice(cursor, start));
    for (const { name, count } of calls) {
      if (node.isTranscriptHiddenControlToolName(name)) continue;
      rows.push({
        kind: 'tool',
        id: nextId(),
        name,
        count,
        completedCount: count,
        imported: true,
        expanded: false,
        ...(finite(m.at) ? { at: m.at, startedAt: m.at, completedAt: m.at } : {}),
        ...(typeof assistant.turnId === 'string' && assistant.turnId ? { turnId: assistant.turnId } : {}),
        ...(assistant.archived === true ? { archived: true } : {}),
      });
    }
    cursor = end;
  }
  pushText(content.slice(cursor));
  return rows;
}

/** A reply may expand into imported prose and tools, and a queued batch into one card per completion.
 * In either case the first visible row keeps the item id and subsequent ids are local to that item. */
export function itemRows(item: Obj): Obj[] {
  const m = asObj(item.meta);
  if (item.type === 'agentMessage') {
    const imported = importedAssistantRows(item, m);
    if (imported !== undefined) {
      const position = text(asObj(m.ext).historyPosition) || undefined;
      for (const row of imported) setHistoryPositions(row, position, position);
      return imported;
    }
  }
  const details = asObj(item.details);
  if (item.type === 'userMessage' && (m.source ?? details.source) === 'task-notification') {
    const content = text(userRow(item, m).text);
    const entries = batchEntries(content, details);
    if (entries.length > 1) {
      const ext = asObj(m.ext);
      return entries
        .map((entry, at) =>
          rowOf({
            ...item,
            id: at === 0 ? (item.id as Json) : `${String(item.id)}:${at}`,
            content: [{ type: 'text', text: content.slice(entry.start, entry.end) }],
            meta: { ...m, ext: { ...ext, execution: entry.execution } },
          })
        )
        .filter((row): row is Obj => row !== null);
    }
  }
  const row = rowOf(item);
  return row === null ? [] : [row];
}

/** A model's thinking as its provider gave it: the whole text, else its summary; '' when it gave neither. */
export function thoughtText(item: Obj): string {
  for (const parts of [item.content, item.summary]) {
    const told = Array.isArray(parts) ? parts.filter((part) => typeof part === 'string' && /\S/.test(part)) : [];
    if (told.length > 0) return told.join('\n\n');
  }
  return '';
}

function rowBody(item: Obj, m: Obj): Obj | null {
  const id = item.id as Json;
  const failed = m.status === 'failed';
  switch (item.type) {
    case 'userMessage':
      return userMessageRow(item, m);
    case 'agentMessage':
      return {
        kind: 'assistant',
        id,
        text: text(item.text),
        ...present('messageId', m.messageId),
        ...atField(m),
        ...routeFields(m),
      };
    case 'reasoning': {
      const said = thoughtText(item);
      const { startedAt, redacted } = asObj(m.ext);
      return said || redacted === true
        ? {
            kind: 'thought',
            id,
            text: said,
            ...(redacted === true ? { redacted } : {}),
            ...(finite(startedAt) ? { startedAt } : {}),
            ...atField(m),
          }
        : null;
    }
    case 'turnEnd':
      return turnEndRow(item, m);
    case 'mcpToolCall':
      return toolRow(
        item,
        m,
        `mcp__${text(item.server)}__${text(item.tool)}`,
        item.arguments as Json,
        outputText(item.result ?? item.error),
        failed || item.error !== undefined
      );
    case 'webSearch':
      return toolRow(item, m, 'web_search', { query: item.query as Json }, undefined, failed);
    case 'toolCall':
      // A stored card states its result once, on its run; a live one may carry `output`.
      return toolRow(
        item,
        m,
        text(item.name),
        item.input as Json,
        outputText(item.output ?? asObj(item.run).result),
        failed
      );
    case 'subAgentActivity':
      return toolRow(
        item,
        m,
        'agent',
        { agent: item.agent as Json, ...(item.threadId === undefined ? {} : { threadId: item.threadId as Json }) },
        undefined,
        failed
      );
    case 'agentJob':
      return toolRow(
        item,
        m,
        'agent',
        {
          ...(item.tag === undefined ? {} : { tag: item.tag as Json }),
          ...(item.taskId === undefined ? {} : { task_id: item.taskId as Json }),
        },
        undefined,
        failed
      );
    case 'contextCompaction':
      // The product's compaction divider (compaction-archive-capture.mjs): status `compacted`, label `Conversation compacted`.
      return {
        kind: 'statusdone',
        id,
        status: 'compacted',
        label: text(m.label) || 'Conversation compacted',
        ...present('detail', m.detail),
        ...atField(m),
      };
    case 'statusRow':
      return {
        kind: item.kind as Json,
        id,
        ...present('label', m.label),
        ...present('detail', m.detail),
        ...routeFields(m),
        ...atField(m),
      };
    default:
      return null;
  }
}

/** The `turndone` row of a turn end (turn.mjs `turnDoneItem`, restore.mjs `restoredTranscriptItems` for a stored completion): the
 * typed members are the row's own attributes, and what only the live end states (`outputTokens`, `thinkingElapsedMs`, `toolCount`,
 * `thoughtShown`, `attemptId`, `completionVerb`, `loopStartedAt`, `backgroundRemaining`) is `meta.ext`, applied last by `rowOf`. */
function turnEndRow(item: Obj, m: Obj): Obj {
  return {
    kind: 'turndone',
    id: item.id as Json,
    ...present('checkpointId', item.checkpointId),
    elapsedMs: item.elapsedMs as Json,
    status: item.status as Json,
    ...present('finalAssistantId', item.finalAssistantId),
    ...present('verb', item.verb),
    ...atField(m),
    ...present('detail', item.detail),
    ...present('errorDetails', item.errorDetails),
    ...routeFields(m),
    ...present('messageId', m.messageId),
    ...(isObj(item.quota) ? { quota: item.quota as Json } : {}),
    ...(isObj(item.errorKind) ? { errorKind: item.errorKind as Json } : {}),
    ...(isObj(item.changes) ? { changes: item.changes as Json } : {}),
  };
}

/** A tool result or argument value as the text the product stores: a string as is, anything else as JSON. */
function outputText(v: unknown): string | undefined {
  if (v === undefined || v === null) return undefined;
  return typeof v === 'string' ? v : JSON.stringify(v);
}

function toolMetaField(value: unknown): Obj {
  const meta = asObj(value);
  const code = text(meta.code);
  if (!code) return {};
  const missing = Array.isArray(meta.missing) ? meta.missing.filter((name) => typeof name === 'string' && name) : [];
  const ownerSessionId = text(meta.ownerSessionId);
  return {
    toolMeta: { code, missing, ...(/^[A-Za-z0-9_.:-]{1,128}$/.test(ownerSessionId) ? { ownerSessionId } : {}) },
  };
}

/** A tool row the transcript does not show: a control tool, a task wait, a pending/unanswered skill call or a built-in skill
 * load, a `call_tool` bridge request judged as the tool it runs. An uncommitted provisional call shows as the row its commit
 * keeps. Imported runs carry counts only (never results) and stay shown. `skillShown`: the core took the skill for no built-in
 * one as the call was made, so its row stands from the call on; the result, once there, decides alone. */
export function isTranscriptHiddenToolRow(row: {
  name?: unknown;
  args?: unknown;
  result?: unknown;
  count?: unknown;
  completedCount?: unknown;
  imported?: unknown;
  skillShown?: unknown;
}): boolean {
  // A background tool call's report card is judged as the tool it ran; a question's shows only as the question's card.
  const reported = node.reportedToolName(row.name, row.args);
  if (
    reported &&
    (node.isQuestionToolName(reported) || node.isTranscriptHiddenToolItem({ name: reported, result: row.result }))
  )
    return true;
  const target = node.toolCallDisplayIdentity(row.name, row.args);
  if (
    node.isTranscriptHiddenControlToolName(target.name) ||
    node.isTaskWaitToolCall(String(target.name ?? ''), target.args)
  )
    return true;
  if (row.imported === true || (row.skillShown === true && !text(row.result).trim())) return false;
  return node.isTranscriptHiddenToolItem({ name: target.name, result: row.result });
}

/** A tool row the transcript draws nothing for where it stands: one it does not show (`isTranscriptHiddenToolRow`), or
 *  another session's open, which shows as a card of the turn that launched its work. */
export function isTranscriptUndrawnToolRow(
  row: Parameters<typeof isTranscriptHiddenToolRow>[0] & { openedBy?: unknown }
): boolean {
  return isObj(row.openedBy) || isTranscriptHiddenToolRow(row);
}

/** A character that paints something (not whitespace or a markdown marker). */
const PAINTING_CHAR = /[^`*_~[\]()<>#|\\!\s]/;

/** Whether still-streaming `text` paints anything: a reply's row shows only with text that does. */
export function textPaints(text: string): boolean {
  return PAINTING_CHAR.test(text);
}

/** A row only the live turn shows, which a reload does not restore: a run notice (restored notices carry their routine,
 * held request or room) and a compaction pass's marker (a restored status row states its status). */
export function isLiveOnlyTranscriptRow(row: { kind?: unknown; status?: unknown }): boolean {
  if (row.kind === 'statusdone') return !row.status;
  return row.kind === 'notice' && !('routine' in row || 'heldRequest' in row || 'room' in row);
}

/** One tool call's row: restore.mjs `restoredToolCallItems` for the call, `attachRestoredToolResult` once it has finished. */
function toolRow(
  item: Obj,
  m: Obj,
  name: string,
  args: Json | undefined,
  output: string | undefined,
  failed: boolean
): Obj | null {
  const ext = asObj(m.ext);
  const finished = typeof m.status === 'string' && FINISHED.has(m.status);
  // A live turn's card starts when its call shows and completes when its result lands (turn-tool-cards.mjs `startedAt: Date.now()`,
  // aggregate-result.mjs `completedAt: Date.now()`), the times its run carries; a restored one reads its message's time for both.
  const run = asObj(item.run);
  const live = run.live === true;
  const completedAt = live && finite(run.completedAt) ? run.completedAt : m.at;
  // A card the core extended with later responses (`agent_response`) states how many it covers on its run.
  const count = Number.isInteger(run.count) && (run.count as number) >= 1 ? (run.count as number) : 1;
  const timing: Obj = {};
  if (finite(m.at)) {
    timing.at = m.at;
    timing.startedAt = live && finite(run.startedAt) ? run.startedAt : m.at;
    if (finished) timing.completedAt = completedAt as Json;
  }
  const row: Obj = {
    kind: 'tool',
    id: item.id as Json,
    name,
    ...(args !== undefined && args !== '' ? { args } : {}),
    expanded: false,
    count,
    completedCount: finished ? count : 0,
    ...timing,
    ...present('callId', run.callId ?? ext.callId),
    ...present('messageId', m.messageId),
  };
  // The core ends a live card as `interrupted` only with the abort's error result: a failed call whose card the Stop ended.
  const stopped = live && m.status === 'interrupted';
  if (live) liveRows.add(row);
  if (stopped) stoppedRows.add(row);
  if (!finished) return row;
  // A stored call no record answers ended with its turn (`interrupted`, no output): stopped, not a call that ran to its end.
  if (!live && m.status === 'interrupted' && output === undefined) row.stopped = true;
  const result = output ?? '';
  row.result = result;
  // The result message's diff is the card's.
  Object.assign(row, node.stringUiDiffPatch(run.uiDiff), toolMetaField(run.toolMeta ?? ext.toolMeta));
  if (typeof run.rawResult === 'string') row.rawResult = run.rawResult;
  // A cancel/crash body is not a red failure (restore.mjs): it shows its own non-error tone.
  const terminal = node.toolResultTerminalStatus(result);
  const { isCallError, isExitError } =
    terminal === 'cancelled' || terminal === 'outcome-unknown'
      ? { isCallError: false, isExitError: false }
      : node.toolCallOutcome(
          { isError: failed || stopped || ext.isError === true || run.isError === true, toolName: name },
          result
        );
  row.isError = isCallError;
  row.errorCount = isCallError ? 1 : 0;
  row.callErrorCount = isCallError ? 1 : 0;
  row.exitErrorCount = isExitError ? 1 : 0;
  return row;
}

/** A tool row that can join an aggregate: a finished per-call card (restore.mjs `mergeRestoredToolItems` merges restored cards,
 * which have all finished; a call still running stays its own card until its result arrives). */
const mergeable = (row: Obj): boolean =>
  row.kind === 'tool' && row.aggregate !== true && row.imported !== true && 'result' in row;
/** A live tool row joins its bucket's aggregate whether or not its result has arrived (`syncAggregateHeader` counts the call at once). */
const liveMergeable = (row: Obj): boolean => row.kind === 'tool' && row.aggregate !== true && row.imported !== true;

/** Collapses every run of two or more consecutive finished tool rows of one bucket into one `__aggregate__` card, shaped exactly
 * like the live turn's (restore.mjs `buildRestoredAggregateItem`), and drops the tool rows the transcript hides. A non-tool row ends
 * a run, and so does the row `follows` names: the row a live text began after, whose own row stands there once it ends. */
export function mergeToolRows(rows: readonly Obj[], follows?: Json): Obj[] {
  return runToEnd(mergeToolRowsSteps(rows, undefined, follows));
}

const runToEnd = (steps: Generator<void, Obj[], void>): Obj[] => {
  for (;;) {
    const r = steps.next();
    if (r.done) return r.value;
  }
};

/** `mergeToolRows` in steps: yields every `ROWS_PER_STEP` rows so a long transcript merges in budgeted turns. */
const ROWS_PER_STEP = 16;

/** The card of a run, by its first row: the run's rows and liveness it was made from. */
const runCards = new WeakMap<Obj, { live: boolean; rows: readonly Obj[]; card: Obj }>();
/** A live standalone card, by its row. */
const standaloneCards = new WeakMap<Obj, Obj>();
/** A live card with its sealed header, by the card: [open, sealed]. */
const sealedCards = new WeakMap<Obj, [Obj | undefined, Obj | undefined]>();
/** A `task` call's row with the task it names (`startedTask`), by its row. */
const taskRows = new WeakMap<Obj, { task: Obj; row: Obj }>();
/** The tasks started in the rows a merged list was made of, by the list; one merged on from it goes on with them. */
const mergedStarts = new WeakMap<readonly Obj[], StartedTasks>();
function withStartedTask(item: Obj, starts: StartedTasks): Obj {
  const task = starts.of(item);
  if (!task) return item;
  const held = taskRows.get(item);
  if (held && held.task.kind === task.kind && held.task.label === task.label) return held.row;
  const row = standsAt({ ...item, startedTask: task }, item, item);
  if (liveRows.has(item)) liveRows.add(row);
  if (stoppedRows.has(item)) stoppedRows.add(row);
  taskRows.set(item, { task, row });
  return row;
}
type RunMember = { item: Obj; category: string };
type NonEmptyRunMembers = readonly [RunMember, ...RunMember[]];

const heldRunCard = (members: NonEmptyRunMembers, live: boolean): Obj | undefined => {
  const held = runCards.get(members[0].item);
  if (!held || held.live !== live || held.rows.length !== members.length) return undefined;
  return held.rows.every((row, i) => row === members[i]?.item) ? held.card : undefined;
};
const sealed = (card: Obj, headerFinalized: boolean): Obj => {
  const held = sealedCards.get(card) ?? [undefined, undefined];
  const at = headerFinalized ? 1 : 0;
  let out = held[at];
  if (!out) {
    const edges = cardEdges.get(card);
    out = standsAt({ ...card, headerFinalized }, edges?.first ?? card, edges?.last ?? card);
    held[at] = out;
    sealedCards.set(card, held);
  }
  const hidden = hiddenBefore.get(card);
  if (hidden) hiddenBefore.set(out, hidden);
  else hiddenBefore.delete(out);
  return out;
};
/** A card stands for the records hidden before any of its rows: the run's first row and those between its rows. */
const holdHiddenOfRun = (card: Obj, members: NonEmptyRunMembers): void => {
  const hidden = members.flatMap((member) => hiddenBefore.get(member.item) ?? NO_POSITIONS);
  if (hidden.length > 0) hiddenBefore.set(card, hidden);
  else hiddenBefore.delete(card);
};
/** Where the merge of a list can go on from, by the merged list: pairs of (rows read, merged rows made) after each row that
 *  ends every run before it and is not itself a tool or live-only row. No run, held row or unsealed card reaches across one. */
const mergeMarks = new WeakMap<readonly Obj[], number[]>();
/** A merged list's place in the lists merged on from one another (`mergeToolRowsFrom`): the line they share, and how many of
 *  them came before it. The line holds, for its newest lists, how many leading rows each took over from the one before. */
interface MergeLine {
  kept: number[];
  /** The version `kept[0]` belongs to. */
  first: number;
  latest: number;
}
const mergeLines = new WeakMap<readonly Obj[], { line: MergeLine; version: number }>();
/** A line would otherwise gain a number with every merge of a thread followed for long. A reader is one merge behind (each
 *  frame published is one merge, and it reads each frame); one further behind than this many (a window that was not told of
 *  the thread meanwhile) is answered "not known" and compares the whole list once, as it does a list of another fold. The
 *  number sets only how rarely that happens, at eight bytes a step. */
const MERGE_LINE_STEPS = 256;

/** Test seam: the rows a merge read, counted while a counter is set. */
let mergeCount: { merged: number; copied: number } | null = null;
export function countMergedRows(counter: { merged: number; copied: number } | null): void {
  mergeCount = counter;
}

/** `mergeToolRows(rows)`, continued from `held`, the merge of a list that holds the same rows before index `from`: the rows
 *  `held` made before the last mark at or before `from` are taken over as they are, and only the rest is merged.
 *  `same`: from index `until` to its end, `rows` holds the rows the list `held` was merged from held `moved` places
 *  earlier. The merge then stops at the first mark of `held` inside that stretch (no run, held row or unsealed card
 *  reaches across a mark), and what `held` made after it is taken over as it is: the rows merged are the ones that
 *  changed and those up to the marks around them. */
export function mergeToolRowsFrom(
  held: readonly Obj[] | undefined,
  rows: readonly Obj[],
  from: number,
  same?: { readonly until: number; readonly moved: number },
  follows?: Json
): Obj[] {
  const marks = held && mergeMarks.get(held);
  if (!held || !marks) return mergeToolRows(rows, follows);
  let at = marks.length;
  while (at >= 2 && (marks[at - 2] ?? 0) > from) at -= 2;
  const kept = marks[at - 1];
  const resumeFrom = marks[at - 2];
  if (at === 0 || kept === undefined || resumeFrom === undefined) return mergeToolRows(rows, follows);
  // The first mark of `held` whose own row lies in the stretch shared with it.
  let stop = -1;
  let end = rows.length;
  if (same) {
    for (let next = at; next < marks.length; next += 2) {
      const markPos = marks[next];
      if (markPos === undefined || markPos - 1 < same.until - same.moved) continue;
      if (markPos + same.moved <= rows.length) {
        stop = next;
        end = markPos + same.moved;
      }
      break;
    }
  }
  const merged = runToEnd(
    mergeToolRowsSteps(
      rows,
      {
        rows: held.slice(0, kept),
        marks: marks.slice(0, at),
        from: resumeFrom,
        end,
        starts: mergedStarts.get(held),
      },
      follows
    )
  );
  if (mergedStarts.get(merged)?.takeLate()) return mergeToolRows(rows, follows);
  if (stop >= 0 && same) {
    const made = mergeMarks.get(merged);
    const resume = marks[stop + 1];
    // The merge ended on the mark the shared stretch has there: what follows is what `held` made after it.
    if (!made || resume === undefined || made.at(-2) !== end || made.at(-1) !== merged.length) {
      return mergeToolRowsFrom(held, rows, from, undefined, follows);
    }
    const grew = merged.length - resume;
    for (let next = stop + 2; next < marks.length; next += 2) {
      const pos = marks[next];
      const out = marks[next + 1];
      if (pos !== undefined && out !== undefined) made.push(pos + same.moved, out + grew);
    }
    for (let index = resume; index < held.length; index += 1) {
      const row = held[index];
      if (row !== undefined) merged.push(row);
    }
  }
  if (mergeCount) mergeCount.copied += merged.length;
  // Two lists merged on from the same one are two lines: only the first goes on with `held`'s.
  const before = mergeLines.get(held);
  const line = before && before.version === before.line.latest ? before.line : { kept: [], first: 1, latest: 0 };
  line.kept.push(kept);
  line.latest += 1;
  if (line.kept.length > MERGE_LINE_STEPS) {
    line.kept.shift();
    line.first += 1;
  }
  if (line !== before?.line) mergeLines.set(held, { line, version: 0 });
  mergeLines.set(merged, { line, version: line.latest });
  return merged;
}

/** How many leading rows of `rows` are the rows of `held`, in the same places, when `rows` was merged on from `held`
 *  (`mergeToolRowsFrom`, in any number of steps the line still holds); undefined when that is not known. */
export function rowsHeldFrom(rows: readonly unknown[], held: readonly unknown[]): number | undefined {
  if (rows === held) return rows.length;
  const next = mergeLines.get(rows as readonly Obj[]);
  const prior = mergeLines.get(held as readonly Obj[]);
  if (!next || !prior || next.line !== prior.line || next.version <= prior.version) return undefined;
  const { kept, first } = next.line;
  if (prior.version + 1 < first) return undefined;
  let count = held.length;
  for (let version = prior.version + 1; version <= next.version; version += 1) {
    const keptAt = kept[version - first];
    if (keptAt !== undefined) count = Math.min(count, keptAt);
  }
  return count;
}

export function* mergeToolRowsSteps(
  rows: readonly Obj[],
  resume?: { rows: Obj[]; marks: number[]; from: number; end?: number; starts?: StartedTasks | undefined },
  follows?: Json
): Generator<void, Obj[], void> {
  const merged: Obj[] = resume?.rows ?? [];
  const marks: number[] = resume?.marks ?? [];
  let run: { bucket: string; live: boolean; turnId: string; members: [RunMember, ...RunMember[]] } | null = null;
  // A run of any length aggregates in steps too: one step per `ROWS_PER_STEP` of its members.
  function* flushRun(): Generator<void, void, void> {
    if (!run) return;
    const { members, live } = run;
    run = null;
    if (live) liveCards.push({ at: merged.length, stopped: members.some((member) => stoppedRows.has(member.item)) });
    // A restore merges two or more finished cards (`mergeRestoredToolItems`); a live turn's tool cards put every call of a bucket on an aggregate, even one.
    if (members.length >= 2 || live) {
      const reused = heldRunCard(members, live);
      if (reused) {
        holdHiddenOfRun(reused, members);
        merged.push(reused);
        return;
      }
      const card = yield* aggregateRowSteps(members, live);
      // Node archives the card itself (compaction-view.mjs `archivedItem`): a card of calls a compaction took dims as they do.
      const shown = members.every((member) => member.item.archived === true) ? { ...card, archived: true } : card;
      const firstMember = members[0].item;
      const lastMember = members.at(-1)?.item ?? firstMember;
      standsAt(shown, firstMember, lastMember);
      holdHiddenOfRun(shown, members);
      runCards.set(firstMember, { live, rows: members.map((member) => member.item), card: shown });
      merged.push(shown);
    } else for (const member of members) merged.push(member.item);
  }
  // A live card's header is sealed (`finalizeToolHeaders`, header-sync.mjs:13-31) once the block it is in ends: the turn's next
  // non-tool row (`clearAggregateContinuation` at assistant text, a steer or a compact, turn.mjs:256,322; the turn's end,
  // `finalizeToolCards`, turn-tool-cards.mjs:291, which a Stop runs too). Until then it shows the active header form, finished or not.
  const liveCards: { at: number; stopped: boolean }[] = [];
  let seen = 0;
  const end = resume?.end ?? rows.length;
  if (mergeCount) mergeCount.merged += end - (resume?.from ?? 0);
  let hidden: string[] = [];
  const starts = resume?.starts ?? new StartedTasks();
  for (let index = resume?.from ?? 0; index < end; index += 1) {
    const row = rows[index];
    if (row) starts.add(row);
  }
  for (let index = resume?.from ?? 0; index < end; index += 1) {
    const row = rows[index];
    const item = row && withStartedTask(row, starts);
    if (!item) continue;
    if (++seen % ROWS_PER_STEP === 0) yield;
    if (item.kind === 'tool' && isTranscriptHiddenToolRow(item)) {
      const position = historyPositionOf(item);
      if (position !== undefined) hidden.push(position);
      continue;
    }
    if (hidden.length > 0) {
      hiddenBefore.set(item, hidden);
      hidden = [];
    } else hiddenBefore.delete(item);
    // Another session's open this conversation keeps belongs to the launch it names: it joins no run of the calls around it,
    // and ends none.
    if (item.kind === 'tool' && item.openedBy !== undefined) {
      merged.push(item);
      continue;
    }
    const live = liveRows.has(item);
    if (!(live ? liveMergeable(item) : mergeable(item))) {
      yield* flushRun();
      merged.push(item);
      // Every live card before such a row is sealed whatever follows (`lastOther` below is at or past it).
      if (item.kind !== 'tool' && !isLiveOnlyTranscriptRow(item)) marks.push(index + 1, merged.length);
      continue;
    }
    const category = node.classifyToolCategory(item.name as string, item.args);
    // Agent cards never merge on restore: the live rule scopes their grouping to one provider batch.
    const bucket = category === 'Agent' ? '' : node.aggregateBucketForCategory(category);
    if (!bucket) {
      yield* flushRun();
      // A live standalone card (`standaloneCardSpec`) is sealed (`finalizeToolHeaders`) and shown (`materialize`) when its turn ends.
      let card = live ? standaloneCards.get(item) : item;
      if (!card) {
        card = standsAt({ ...item, headerFinalized: true, deferredDisplayReady: true }, item, item);
        standaloneCards.set(item, card);
      }
      merged.push(card);
      continue;
    }
    const itemTurnId = typeof item.turnId === 'string' ? item.turnId : '';
    if (
      run &&
      run.bucket === bucket &&
      run.live === live &&
      (!run.turnId || !itemTurnId || run.turnId === itemTurnId)
    ) {
      if (!run.turnId && itemTurnId) run.turnId = itemTurnId;
      run.members.push({ item, category });
    } else {
      yield* flushRun();
      run = { bucket, live, turnId: itemTurnId, members: [{ item, category }] };
    }
    if (follows != null && item.id === follows) yield* flushRun();
  }
  yield* flushRun();
  let lastOther = merged.length - 1;
  while (lastOther >= 0) {
    const row = merged[lastOther];
    if (!row || (row.kind !== 'tool' && !isLiveOnlyTranscriptRow(row))) break;
    lastOther--;
  }
  for (const { at, stopped } of liveCards) {
    const card = merged[at];
    if (card) merged[at] = sealed(card, stopped || at < lastOther);
  }
  const last = merged.at(-1);
  if (last && hidden.length > 0) hiddenAfter.set(last, hidden);
  else if (last) hiddenAfter.delete(last);
  mergeMarks.set(merged, marks);
  mergedStarts.set(merged, starts);
  return merged;
}

function aggregateCall(item: Obj, category: string, live: boolean): AggregateCall {
  const callId = live ? item.callId : item.id;
  if (!('result' in item)) {
    return {
      callId,
      name: item.name as string,
      args: item.args,
      category,
      isError: false,
      isCallError: false,
      isExitError: false,
      exitCode: null,
      resultText: null,
      rawResultText: null,
      resolved: false,
      startedAt: item.startedAt,
      completedAt: null,
      summary: null,
    } as unknown as AggregateCall;
  }
  const resultText = String(item.result ?? '');
  const rawResultText = String(item.rawResult ?? item.result ?? '');
  // The summary is read from the whole output: a row the core cut says the counts the whole had.
  const stats = cutOutputStatsOf(item);
  const summarized = (text: string): string => (stats ? paddedToWholeLines(text, stats) : text);
  if (live) {
    const outcome = node.toolResultDisplay({ isError: item.isError === true }, rawResultText, item.name as string);
    return {
      callId,
      name: item.name as string,
      args: item.args,
      category,
      isError: outcome.isError,
      isCallError: outcome.isCallError,
      isExitError: outcome.isExitError,
      exitCode: outcome.exitCode,
      resultText: outcome.text,
      rawResultText,
      ...node.stringUiDiffPatch(item.uiDiff),
      resolved: true,
      startedAt: item.startedAt,
      completedAt: item.completedAt,
      summary: !outcome.isError
        ? node.summarizeToolResult(item.name as string, item.args, summarized(rawResultText), outcome.isError)
        : null,
    };
  }
  const { exitCode, isExitError, isCallError } = node.toolCallOutcome(
    { isError: item.isError === true, toolName: item.name as string },
    resultText
  );
  return {
    callId,
    name: item.name as string,
    args: item.args,
    category,
    isError: isCallError,
    isCallError,
    isExitError,
    exitCode,
    resultText,
    rawResultText,
    ...node.stringUiDiffPatch(item.uiDiff),
    resolved: true,
    startedAt: item.startedAt,
    completedAt: item.completedAt,
    summary:
      !isCallError && resultText.trim()
        ? node.summarizeToolResult(item.name as string, item.args, summarized(resultText), false)
        : null,
  };
}

/** The member an unfinished card made of a row, by the row. A member is a function of its row alone, so a row that did not
 *  change (a sibling of the call whose preview grew) keeps the member it had, and what draws it is not drawn again. */
const unfinishedMembers = new WeakMap<Obj, { live: boolean; member: Obj }>();
function keptMembers(toolMembers: Obj[], members: NonEmptyRunMembers, live: boolean): Obj[] {
  return toolMembers.map((member, i) => {
    const item = members[i]?.item;
    if (!item) return member;
    const held = unfinishedMembers.get(item);
    if (held?.live === live) return held.member;
    unfinishedMembers.set(item, { live, member });
    return member;
  });
}

function* aggregateRowSteps(members: NonEmptyRunMembers, live: boolean): Generator<void, Obj, void> {
  const header: AggregateHeader = { categories: new Map(), categoryOrder: [] };
  const calls: AggregateCall[] = [];
  for (const { item, category } of members) {
    if (calls.length % ROWS_PER_STEP === ROWS_PER_STEP - 1) yield;
    node.mergeAggregateCategoryEntries(
      header,
      node.aggregateToolCategoryEntries(item.name as string, item.args, category)
    );
    calls.push(aggregateCall(item, category, live));
  }
  const loadingTargets = yield* node.aggregateLoadingTargetsSteps(calls);
  const first = members[0].item;
  const turnId = members
    .map((member) => (typeof member.item.turnId === 'string' ? member.item.turnId : ''))
    .find(Boolean);
  // Ownership belongs to the individual call, not to an aggregate that can contain different owners; so does how it ended.
  function* restoreMemberMetadata(toolMembers: Obj[]): Generator<void, Obj[], void> {
    for (const [i, member] of toolMembers.entries()) {
      if (i % ROWS_PER_STEP === ROWS_PER_STEP - 1) yield;
      const item = members[i]?.item;
      if (!item) continue;
      if (item.toolMeta !== undefined) member.toolMeta = item.toolMeta;
      if (item.startedTask !== undefined) member.startedTask = item.startedTask;
      if (item.stopped === true) member.stopped = true;
      if (item.provisional === true) member.provisional = true;
      if (item.inputStreaming === true) member.inputStreaming = true;
      if (finite(item.inputReadyAt)) member.inputReadyAt = item.inputReadyAt;
      if (item.skillShown === true) member.skillShown = true;
      // The row's own id names the call from its first card to its stored row: the core keeps the card's id when the
      // provider's id comes late (`run.callId` then changes) and gives the stored call the card's id
      // (`apply_provisional_tool_identities`). A live member's id is its provider id.
      if (item.id != null) member.rowId = item.id;
      // What the core said of a member whose output it cut: its length, that the whole is read on request, and the counts its facts
      // read. A live member is named by its call; the core knows the row by its own id.
      for (const field of CORE_CUT_FIELDS) if (item[field] !== undefined) member[field] = item[field];
      if (live && item.remoteOutputOnRequest === true && item.id != null) member.coreItemId = item.id;
    }
    return toolMembers;
  }
  const resolvedCount = calls.filter((call) => call.resolved).length;
  if (resolvedCount < calls.length) {
    return {
      kind: 'tool',
      id: first.id as Json,
      name: '__aggregate__',
      args: { categoryOrder: header.categoryOrder, ...(loadingTargets.length > 0 ? { loadingTargets } : {}) },
      count: calls.length,
      completedCount: resolvedCount,
      categories: Object.fromEntries(header.categories) as unknown as Json,
      toolMembers: keptMembers(
        yield* restoreMemberMetadata((yield* node.aggregateToolMembersSteps(calls)) as Obj[]),
        members,
        live
      ),
      aggregate: true,
      result: null,
      rawResult: null,
      isError: false,
      expanded: false,
      headerFinalized: false,
      ...(turnId ? { turnId } : {}),
      ...(first.startedAt != null ? { startedAt: first.startedAt } : {}),
      deferredDisplayReady: true,
    };
  }
  // Every pass over the members below steps with the same quantum: the Node helpers' stepped forks, and the two small ones here.
  const outcomePatch = yield* node.aggregateResultPatchSteps({ calls }, calls, calls.length);
  if (Array.isArray(outcomePatch.toolMembers)) yield* restoreMemberMetadata(outcomePatch.toolMembers as Obj[]);
  let latestUiDiff: Obj | undefined;
  for (let i = members.length - 1; i >= 0; i--) {
    if ((members.length - i) % ROWS_PER_STEP === 0) yield;
    const item = members[i]?.item;
    if (item && Object.hasOwn(item, 'uiDiff')) {
      latestUiDiff = item;
      break;
    }
  }
  const last = members.at(-1)?.item ?? first;
  const callIds: Json[] = [];
  for (let i = 0; i < members.length; i++) {
    if (i % ROWS_PER_STEP === ROWS_PER_STEP - 1) yield;
    const callId = members[i]?.item.callId;
    if (callId) callIds.push(callId as Json);
  }
  const doneCategories = yield* node.aggregateDoneCategoriesSteps(calls);
  const rawResult = yield* node.aggregateRawResultSteps(calls);
  // `finalizeAggregateCard(…, { cancelled })` (aggregate-result.mjs:80-91): a card the Stop ended keeps the cancelled marker.
  if (live && members.some((member) => stoppedRows.has(member.item))) {
    const detail = node.withCancelledResultMarker((outcomePatch as Obj).result, outcomePatch as Obj);
    Object.assign(outcomePatch as Obj, { result: detail, text: detail });
  }
  let displayMeta: Obj = {};
  if (live) displayMeta = { deferredDisplayReady: true };
  else if (first.at != null) displayMeta = { at: first.at };
  return {
    kind: 'tool',
    id: first.id as Json,
    name: '__aggregate__',
    args: { categoryOrder: header.categoryOrder, ...(loadingTargets.length > 0 ? { loadingTargets } : {}) },
    aggregate: true,
    ...(!live && callIds.length > 0 ? { callIds } : {}),
    categories: Object.fromEntries(header.categories) as unknown as Json,
    doneCategories: doneCategories as unknown as Json,
    completedCount: calls.length,
    ...(outcomePatch as Obj),
    // A member that ended with its turn, not answered, is the card's outcome too: it did not run to its end.
    ...(members.some((member) => member.item.stopped === true) ? { stopped: true } : {}),
    rawResult: rawResult || null,
    ...(latestUiDiff ? { uiDiff: latestUiDiff.uiDiff } : {}),
    expanded: false,
    headerFinalized: true,
    ...displayMeta,
    ...(turnId ? { turnId } : {}),
    ...(first.startedAt != null ? { startedAt: first.startedAt } : {}),
    ...(last.completedAt != null ? { completedAt: last.completedAt } : {}),
  };
}

/** The rows the calls of `card` were merged from, as far as it tells them, for a merge that makes their cards again; a row
 *  that is no card of several calls as it is. */
export function callRowsOf(card: Obj): Obj[] {
  if (card.aggregate !== true || !Array.isArray(card.toolMembers)) return [card];
  // Only a live turn's card says it is ready: its members are named by their provider ids and hold their output as shown.
  const live = card.deferredDisplayReady === true;
  const members = card.toolMembers as Obj[];
  const named = Array.isArray(card.callIds) && card.callIds.length === members.length ? card.callIds : [];
  return members.map(({ rowId, id, result, ...member }, at) => ({
    ...member,
    id: (rowId ?? id) as Json,
    ...present('callId', live ? id : named[at]),
    ...present('turnId', card.turnId),
    ...(finite(card.at) ? { at: card.at } : {}),
    ...(member.completedCount === 0 ? {} : { result: (live ? member.rawResult : result) as Json }),
  }));
}

const ATTACHMENT_ID = /^[a-f0-9]{64}$/;
const ATTACHMENT_KINDS = new Set(['image', 'file', 'text']);
const bare = (digest: unknown): string => text(digest).replace(/^sha256:/, '');

/** `normalizeMessageAttachments` (transcript-metadata.mjs): well-formed records, at most 64, each keyed by the bare content
 * hash and repeating it as `attachmentRef`; one per name the bytes were shown under, as the core records them, so identical
 * bytes sent under two names stay two attachments. A repeat replaces the earlier record and takes the newest place. */
function attachmentRecords(value: unknown): Obj[] {
  if (!Array.isArray(value)) return [];
  const out: Obj[] = [];
  for (const entry of value) {
    const raw = asObj(entry);
    const id = text(raw.id);
    const name = String(raw.name || 'attachment').slice(0, 200);
    if (!ATTACHMENT_ID.test(id)) continue;
    const repeat = out.findIndex((kept) => kept.id === id && kept.name === name);
    if (repeat >= 0) out.splice(repeat, 1);
    else if (out.length >= 64) continue;
    const original = asObj(raw.original);
    out.push({
      id,
      attachmentRef: id,
      kind: ATTACHMENT_KINDS.has(text(raw.kind)) ? text(raw.kind) : 'file',
      name,
      mimeType: String(raw.mimeType || 'application/octet-stream').slice(0, 100),
      size: finite(Number(raw.size)) && Number(raw.size) >= 0 ? Number(raw.size) : 0,
      ...(ATTACHMENT_ID.test(text(original.attachmentRef))
        ? {
            original: {
              attachmentRef: original.attachmentRef as Json,
              mimeType: text(original.mimeType).slice(0, 100),
            },
          }
        : {}),
    });
  }
  return out;
}
const attachmentsField = (value: unknown): Obj => {
  const attachments = attachmentRecords(value);
  return attachments.length ? { attachments } : {};
};

/** `normalizeMessageReactions` (transcript-metadata.mjs). */
function reactionsField(value: unknown): Obj {
  if (!Array.isArray(value)) return {};
  const out: Obj[] = [];
  for (const entry of value) {
    const raw = asObj(entry);
    const agentId = text(raw.agentId);
    const emoji = text(raw.emoji);
    if (
      !/^[A-Za-z0-9._-]{1,80}$/.test(agentId) ||
      !emoji ||
      emoji.length > 16 ||
      out.some((r) => r.agentId === agentId)
    )
      continue;
    out.push({ agentId, emoji, ...(finite(raw.at) ? { at: raw.at } : {}) });
  }
  return out.length ? { reactions: out } : {};
}

function routineTriggerField(value: unknown): Obj {
  const trigger = asObj(value);
  const name = text(trigger.name).trim().slice(0, 200);
  if (!name || (trigger.kind !== 'schedule' && trigger.kind !== 'webhook')) return {};
  return {
    routineTrigger: { kind: trigger.kind, name, ...present('event', text(trigger.event).trim().slice(0, 200)) },
  };
}

/** The typed source of a user-role item that the product shows as something other than the user's prompt. */
const NOTICE_SOURCES = new Set(['schedule-result', 'held-request', 'task-notification']);
/** The ext keys the source branches consume to build the row themselves (the stored payloads, not row attributes). */
const SOURCE_PAYLOAD_KEYS = [
  'routine',
  'heldRequest',
  'execution',
  'attachments',
  'messageId',
  'posted',
  'name',
  'args',
  'isError',
];

/** `meta.ext` as row attributes: for a notice or card source the stored payloads it was built from are not row attributes. */
function extOf(item: Obj, m: Obj): Obj {
  const ext = asObj(m.ext);
  if (item.type === 'turnEnd' && text(ext.clientSubmissionId)) {
    // Node's turn end names the prompt by the row id it shows, the submission id (`checkpointId`, turn.mjs `turnDoneItem`);
    // the core's own `checkpointId` is the user item's id, the submission riding in `ext`. A client names a prompt by what it
    // shows (rewind resolves the submission id), so the row shows Node's value.
    const { clientSubmissionId, ...rest } = ext;
    return { ...rest, checkpointId: text(clientSubmissionId) };
  }
  if (item.type !== 'userMessage' || !NOTICE_SOURCES.has(text(m.source ?? asObj(item.details).source))) return ext;
  const rest = { ...ext };
  for (const k of SOURCE_PAYLOAD_KEYS) delete rest[k];
  return rest;
}

/** Posted into the thread outside any turn (restore.mjs `isPostedMessage`): stamped so, or a message id minted by the routine
 * delivery (`routine_<runId>`). */
const postedField = (posted: unknown, messageId: unknown): Obj =>
  posted === true || text(messageId).startsWith('routine_') ? { posted: true } : {};

function handoffFiles(value: unknown): Obj[] {
  return (Array.isArray(value) ? value.map(asObj) : [])
    .filter((f) => typeof f.path === 'string' && f.path !== '')
    .slice(0, 8)
    .map((f) => ({
      name: String(f.name || 'file').slice(0, 200),
      path: text(f.path).slice(0, 1024),
      kind: ATTACHMENT_KINDS.has(text(f.kind)) ? text(f.kind) : 'file',
      mimeType: String(f.mimeType || 'application/octet-stream').slice(0, 100),
      // biome-ignore lint/complexity/useMathMinMax: a NaN size must become 0, which Math.max would keep as NaN.
      size: Number(f.size) >= 0 ? Number(f.size) : 0,
      ...(ATTACHMENT_ID.test(text(f.id)) ? { id: f.id as Json } : {}),
    }));
}

function taskRoutineNotice(routine: Obj, attachmentSources: unknown[]): Obj {
  const session = routine.target === 'session';
  const status = text(routine.status);
  const what =
    ({ started: 'started', blocked: 'waiting for confirmation' } as Record<string, string>)[status] || status;
  const files = handoffFiles(routine.files);
  const summary = routine.summary;
  return {
    text: `🛠 ${session ? 'Session' : 'Agent task'} ${what} · ${text(routine.name)}${summary ? ` — ${text(summary)}` : ''}`,
    tone: status === 'failed' ? 'warn' : 'info',
    routine: {
      kind: 'task',
      ...(routine.name === undefined ? {} : { name: routine.name }),
      ...(routine.status === undefined ? {} : { status: routine.status }),
      ...(summary === undefined ? {} : { summary }),
      ...(routine.sessionId === undefined ? {} : { sessionId: routine.sessionId }),
      ...(session ? { target: 'session' } : {}),
      ...present('agentId', routine.agentId),
      ...present('sendId', routine.sendId),
      ...(Array.isArray(routine.sendIds) && routine.sendIds.length > 1 ? { sendIds: routine.sendIds } : {}),
      ...(files.length ? { files } : {}),
      ...present('line', routine.line),
    },
    ...attachmentsField(attachmentSources.flatMap((source) => (Array.isArray(source) ? source : []))),
  };
}

/** `routineResultNotice` (routine-result.mjs): the line, tone and `routine` payload of a stored routine result. */
function routineNotice(ext: Obj, attachments: unknown): Obj {
  const routine = asObj(ext.routine);
  if (routine.omitted !== undefined && Number(routine.omitted) > 0)
    return {
      text: `⏱ Routine results omitted: ${routine.omitted}`,
      tone: 'info',
      routine: { omitted: routine.omitted },
    };
  if (routine.relayFailed !== undefined && Number(routine.relayFailed) > 0) {
    return {
      text: `⚠ Task results not relayed: ${routine.relayFailed} — they are shown above`,
      tone: 'warn',
      routine: { relayFailed: routine.relayFailed },
    };
  }
  if (routine.kind === 'task') return taskRoutineNotice(routine, [attachments, ext.attachments]);
  const webhook = routine.kind === 'webhook';
  const failed = routine.status === 'failed';
  const summary = String(routine.summary || '');
  let detail = summary;
  if (failed) detail = summary ? `Failed: ${summary}` : 'Failed';
  const failureMeta: Obj = {};
  if (failed) {
    Object.assign(failureMeta, present('reason', routine.reason));
    if (routine.paused) failureMeta.paused = true;
  }
  return {
    text: `${webhook ? '🔗 Webhook' : '⏱ Schedule'} · ${String(routine.name || '')}${detail ? ` — ${detail}` : ''}`,
    tone: failed ? 'warn' : 'info',
    routine: {
      ...(webhook ? { kind: 'webhook' } : {}),
      name: String(routine.name || ''),
      status: failed ? 'failed' : 'completed',
      summary,
      ...present('runId', routine.runId),
      ...present('runSessionId', routine.runSessionId),
      ...failureMeta,
    },
  };
}

/** `heldRequestNotice` (held-message.mjs). */
function heldNotice(held: Obj): Obj {
  const what = `${text(held.tool) || 'tool'}${held.target ? ` → ${text(held.target)}` : ''}`;
  const label = (
    { pending: 'Approval needed', approved: 'Approved', denied: 'Denied', expired: 'Expired (denied)' } as Record<
      string,
      string
    >
  )[text(held.status)];
  return {
    text: `⏸ ${label || 'Approval needed'} · ${what}`,
    tone: held.status === 'pending' ? 'warn' : 'info',
    heldRequest: held,
  };
}

/** The tool call a completion reports, as the card of a session that was loaded when the call ended names it: the call's own
 * result, not the envelope around it. */
function reportedCall(envelope: string): { tool: string; args: Obj; result: string } | null {
  const told = node.parseTaskNotification(envelope);
  const tool = /^Tool call "([^"]+)" /.exec(told?.summary ?? '')?.[1];
  if (!told || !tool) return null;
  const { tag, error } = told;
  return {
    tool,
    args: { ...(tag ? { tag, label: tag } : {}), ...(error ? { error } : {}), tool },
    result: told.result || error || told.summary,
  };
}

function taskNotificationCard(id: Json, exec: Obj, result: string, messageId: unknown, m: Obj): Obj {
  const surface = (text(exec.surface) || 'task').toLowerCase();
  const status = text(exec.status).toLowerCase();
  const call = surface === 'tool' ? reportedCall(result) : null;
  return {
    kind: 'tool',
    id,
    ...present('messageId', messageId),
    name: [surface, call?.tool].find((name) => name && ['agent', 'shell', 'web_search'].includes(name)) ?? 'task',
    args: {
      type: 'result',
      ...(status ? { status } : {}),
      ...(exec.id === undefined ? {} : { task_id: exec.id }),
      surface,
      ...call?.args,
    },
    result: call?.result ?? result,
    rawResult: result,
    isError: /^(failed|error|timeout|cancelled|canceled|killed)$/i.test(status) || /^error:/i.test(result),
    expanded: false,
    count: 1,
    completedCount: 1,
    ...(finite(m.at) ? { at: m.at, startedAt: m.at, completedAt: m.at } : {}),
  };
}

/** A user-role item by its typed message source (`meta.source`; the core drops `skill` and `hook` rows and sends internal wrappers
 * and interrupted ends as typed records, so nothing here reads text). Some older items keep their payloads and stamps in `meta.ext`. */
function userMessageRow(item: Obj, m: Obj): Obj | null {
  const id = item.id as Json;
  const body = userRow(item, m);
  const ext = asObj(m.ext);
  // The row's facts the item states in `details` (UserRowDetails): its source and held request.
  const details = asObj(item.details);
  const held = isObj(ext.heldRequest) ? ext.heldRequest : details.heldRequest;
  const messageId = m.messageId ?? ext.messageId;
  const stamp: Obj = {
    ...present('messageId', messageId),
    ...(finite(m.at) && m.at ? { at: m.at } : {}),
    ...postedField(m.posted ?? ext.posted, messageId),
  };
  const source = m.source ?? details.source;
  switch (source) {
    case 'schedule-result':
      return { kind: 'notice', id, ...routineNotice(ext, body.attachments), ...stamp };
    case 'held-request':
      // A held request without its id cannot be answered, so it has no row.
      return isObj(held) && held.id ? { kind: 'notice', id, ...heldNotice(held), ...stamp } : null;
    case 'steering':
      return { ...body, steered: true };
    case 'task-notification':
      return taskNotificationCard(id, asObj(ext.execution), text(body.text), messageId, m);
    default: {
      // `import` renders verbatim, as a plain prompt; any other source names the runtime's own message to the model.
      const runtime =
        (typeof source === 'string' && !PERSON_SOURCES.has(source)) ||
        ext.synthetic === true ||
        ext.retryContinuation === true;
      return runtime && body.typed !== true ? { ...body, synthetic: true } : body;
    }
  }
}

/** The user-row sources whose text is a person's (or a routine's marker), shown as a prompt. */
const PERSON_SOURCES = new Set(['import', 'routine-trigger']);

function attachmentPart(p: Obj): Obj {
  const blob = asObj(p.blob);
  const mimeType = text(blob.mediaType) || 'application/octet-stream';
  const original = asObj(p.original);
  return {
    id: bare(blob.digest),
    kind: (p.kind ?? null) as Json,
    name: text(p.filename) || (mimeType.startsWith('image/') ? 'image' : 'file'),
    mimeType,
    size: blob.bytes as Json,
    ...(original.digest === undefined
      ? {}
      : { original: { attachmentRef: bare(original.digest), mimeType: text(original.mediaType) } }),
  };
}

/** A user message: its text parts form the prompt `text` (a pasted text is part of the prompt); an attachment part is a record of
 * `attachments` keyed by the blob's content hash. */
function userRow(item: Obj, m: Obj): Obj {
  const parts = Array.isArray(item.content) ? item.content.map(asObj) : [];
  const attachments = parts.filter((p) => p.type === 'attachment').map(attachmentPart);
  const details = asObj(item.details);
  const imageRefs = details.imageRefs;
  // restore.mjs `restoredTranscriptMetadata`: the stored attachments (`meta.transcript.attachments`, the core's
  // `details.attachments`) the pasted-text and file chips read and open from the store.
  const stored = Array.isArray(details.attachments) ? details.attachments : [];
  return {
    kind: 'user',
    // Node's row id is the submission id (`pushUserOrSyntheticItem(text, id)`), which a client matches its pending bubble by
    // (conversation-prompt-items.ts `pendingPromptTranscriptItems`); the core carries it as `clientSubmissionId`.
    id: (text(item.clientSubmissionId) || item.id) as Json,
    text: parts
      .filter((p) => p.type === 'text' || p.type === 'pastedText')
      .map((p) => text(p.text))
      .join(''),
    ...present('messageId', m.messageId),
    ...atField(m),
    ...routeFields(m),
    ...present('device', item.device),
    ...present('checkpointId', item.checkpointId),
    // `persistedUserTranscriptMetadata`: who sent a message of another session.
    ...present('sender', details.sender),
    ...present('fromAgent', details.fromAgent),
    ...present('fromSession', details.fromSession),
    ...present('fromName', details.fromName),
    ...(details.typed === true ? { typed: true } : {}),
    ...routineTriggerField(details.routineTrigger),
    ...reactionsField(details.reactions),
    ...attachmentsField([...attachments, ...stored]),
    // restore.mjs: each `[Image: …]` line's stored original, which the transcript chip draws its picture from.
    ...(Array.isArray(imageRefs) && imageRefs.length ? { imageRefs: imageRefs as Json } : {}),
    ...(Array.isArray(item.appliedSkills) && item.appliedSkills.length
      ? { appliedSkills: item.appliedSkills.filter((s) => typeof s === 'string' && s) }
      : {}),
  };
}

/** `roomRowTargets` (agent-room.mjs): a row's addressees as `{ id, name }`, from lists or the single strings older rows carry. */
function roomTargets(row: Obj): { id: string; name: string }[] {
  const ids = (Array.isArray(row.to) ? row.to : [row.to]).filter(
    (id): id is string => typeof id === 'string' && id !== ''
  );
  const names = Array.isArray(row.toName) ? row.toName : [row.toName];
  return ids.map((id, i) => ({ id, name: (typeof names[i] === 'string' && names[i]) || id }));
}

/** `roomRowText` (agent-room.mjs): the plain-text line of a row. */
function roomRowText(room: Obj, body: string): string {
  const names = Array.isArray(room.names) ? room.names.join(', ') : '';
  const who = names || text(room.name) || text(room.speaker) || 'agent';
  if (room.kind === 'user' || room.kind === 'speech') return body;
  if (room.kind === 'notice') return `${who} · ${body}`;
  if (room.kind === 'pass') return room.failed ? `${who} · no reply` : `${who} · pass`;
  if (room.kind === 'cap' && room.usage) return 'Paused: the usage limit was reached.';
  if (room.kind === 'cap') return 'Stopped at the room limit. Continue to run another batch.';
  if (room.kind === 'stopped') return 'Stopped.';
  return 'Interrupted.';
}

function roomRowItem(item: Obj, m: Obj): Obj {
  const { at: _at, ...stored } = asObj(item.room);
  const images = item.images;
  const targets = roomTargets(stored);
  const room: Obj = targets.length
    ? { ...stored, to: targets.map((t) => t.id), toName: targets.map((t) => t.name) }
    : stored;
  const messageId = text(m.messageId);
  const user = room.kind === 'user';
  let sender: Obj = {};
  if (user && room.fromSession) sender = room.fromAgent ? { fromAgent: room.fromAgent } : { sender: 'lead' };
  return {
    kind: user ? 'user' : 'notice',
    id: user && messageId ? messageId : (item.id as Json),
    text: roomRowText(room, text(item.text)),
    ...(user ? {} : { tone: 'info' }),
    room: { ...room, ...(messageId ? { id: messageId } : {}), ...atField(m) },
    ...(messageId ? { messageId } : {}),
    ...atField(m),
    ...(user || room.kind === 'speech' ? attachmentsField(item.attachments) : {}),
    ...(user && Array.isArray(images) && images.length ? { images } : {}),
    ...(user ? reactionsField(item.reactions) : {}),
    ...sender,
  };
}

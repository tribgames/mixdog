import { patchLineCounts } from './patch-digests.mjs';
import { sha256Bytes } from './sha256';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { toolCallDisplayIdentity } from '../../../../packages/protocol-client/src/rows/tool-primitives.mjs';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { extractErrorCause, formatToolSurface } from '../../../../packages/protocol-client/src/rows/tool-surface.mjs';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { agentActionTitle, agentNameFromResult, agentResponseTitle, bridgeDescribeResult, deriveToolCardModel, resultTerminalStatus } from '../../../../packages/protocol-client/src/rows/tool-card-model.mjs';
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { isEmptyLookupResult } from '../../../../packages/protocol-client/src/rows/tool-result-summary.mjs';
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { readRowsForDisplay } from '../../../../packages/protocol-client/src/rows/read-row-numbers.mjs';
// @ts-expect-error Shared runtime module is JavaScript.
import { parseTaskNotification, shownTaskStart } from '../../../../packages/protocol-client/src/shared/task-notification-envelope.mjs';

export interface ToolHeaderFailure {
  kind: 'failed' | 'timeout' | 'stale' | 'cancelled';
  head?: string;
  reasonKind?: 'context_too_large' | 'no_first_response' | 'no_progress' | '';
  duration?: string;
  reason?: string;
  label?: string;
}

/** Set on a phone's copy of a row whose output the host cut
 *  (main/remote-transcript.ts): the facts its whole output gives
 *  (`toolOutputFacts`). Plain data, never words in a language. */
export const REMOTE_OUTPUT_FACTS_FIELD = 'remoteOutputFacts';

/** What a row's tone and its group's summary read from the call's output. */
export interface ToolOutputBasics {
  /** The status the result itself states (`resultTerminalStatus`). */
  resultStatus: string;
  /** The output is a hook's approval denial. */
  hookDenied: boolean;
  /** A bridge load_tool's described / missing / blocked names. */
  described: { described: string[]; missing: string[]; blocked: string[] } | null;
  /** The output is the runtime's note for a lookup that returned no entry. */
  foundNothing: boolean;
}

/** A phrase the extractor leaves for the renderer to put in the active
 *  language: `text` holds \uE000<n>\uE001 where part n goes, each part the
 *  catalog key, English original and options the shared summary passed. */
export interface DeferredText {
  text: string;
  parts: [key: string, original: string, options?: Record<string, unknown>][];
}

/** Everything the collapsed row and its group summary read from a call's
 *  output, as plain data: numbers, flags, enums, raw output text and deferred
 *  translations. A phone's copy of a cut row carries the whole output's
 *  wherever its cut text gives other ones. */
export interface ToolOutputFacts extends ToolOutputBasics {
  /** The shared card model's result summary as the runtime writes it, and deferred for display. */
  summary: string | null;
  summaryDisplay: DeferredText | null;
  /** The card model's header summary, terminal status and failure line (header failure, else detail). */
  summaryText: string;
  terminalStatus: string;
  failure: string;
  failureInfo?: ToolHeaderFailure | null;
  agentResponse: boolean;
  /** An agent call's title as the runtime writes it (localized by `localizeAgentTitle`). */
  agentTitle: string;
  /** The displayed output of a call with no `result` (its background body). */
  bodyFallback?: string;
  /** Read from the displayed output: a routine "ok", an image marker, its
   *  error summary, its text on one line (only when that is one of the
   *  labels it is compared with), a git "staged", and a failed command's
   *  exit code and reason. */
  routine: boolean;
  image: boolean;
  errorSummary: string;
  line: string;
  staged: boolean;
  shellFailure: { exit: string; reason: string };
  /** A git command's output that is a whole patch: the lines it adds and removes. */
  patchCounts: { additions: number; deletions: number } | null;
}

export interface ToolFactsItem {
  name?: unknown;
  args?: unknown;
  result?: unknown;
  rawResult?: unknown;
  isError?: unknown;
  errorCount?: unknown;
  callErrorCount?: unknown;
  exitErrorCount?: unknown;
  count?: unknown;
  completedCount?: unknown;
  startedAt?: unknown;
  completedAt?: unknown;
  headerFinalized?: unknown;
  [key: string]: unknown;
}

export const TOOL_ACTIVITY_ROUTINE_RESULT =
  /^(?:ok|done|success(?:ful)?|completed|finished|updated|written|applied|saved|loaded|cancelled)[.!]?$/i;
const TASK_ENVELOPE_TOOLS = /^(?:task|agent)$/;
const MACHINE_ID = /\b[a-z]+_\d{10,}_([0-9a-f]{4,})\b/gi;
const TOOL_USE_ID = /(?<!task-)\btoolu_[A-Za-z0-9]{10,}([A-Za-z0-9]{6})\b/g;
/** A task's id among other words, by what no other word starts with; one that goes on to an extension names a file. */
const TASK_ID = /\btask(?:-(?:toolu|call)|_call)_[\w~]+(?![\w~]|\.\w)/g;
const HUNK_HEADER = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/;

const DESKTOP_TOOL_ACTIVITY_ALIASES = new Map([
  ['webfetch', 'web_fetch'],
  ['websearch', 'web_search'],
  ['patch', 'apply_patch'],
  ['write', 'edit'],
  ['question', 'request_user_input'],
  ['ask_user', 'request_user_input'],
  ['todowrite', 'update_plan'],
]);

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' ? (value as Record<string, unknown>) : null;
}

function oneLine(value: unknown, max = 180): string {
  const text = String(value || '')
    .replace(/\s+/g, ' ')
    .trim();
  return text.length > max ? `${text.slice(0, Math.max(1, max - 1)).trimEnd()}…` : text;
}

/** `job_1790959235138_971b88` reads as `971b88` and a tool use's id
 *  (`toolu_01Ghcu…W1Sk2`) by its last six characters: the prefix is noise and
 *  the suffix is what tells two apart. A task's id is the one of
 *  `shortTaskId`. Short ids (`a1`) are already readable and stay as they are. */
export function shortMachineId(text: string): string {
  return text.replace(TASK_ID, shortTaskId).replace(MACHINE_ID, '$1').replace(TOOL_USE_ID, '$1');
}

const SHORT_ID_DIGITS = 6;
const SHORT_TASK_IDS_MAX = 500;
const shortTaskIds = new Map<string, string>();

/** The id a model reads for the task `id` (`short_id` of mixdog-protocol `short_note.rs`), so a card, the model's words
 *  and its next call name a task alike. An id with no such form is shortened as in any text. */
export function shortTaskId(id: string): string {
  const kind = id.startsWith('task_call_') ? 'c' : id.startsWith('task-') ? 'b' : '';
  if (!kind) return shortMachineId(id);
  let short = shortTaskIds.get(id);
  if (!short) {
    let left = new DataView(sha256Bytes(new TextEncoder().encode(id)).buffer).getBigUint64(0);
    const radix = BigInt(36);
    short = kind;
    for (let digit = 0; digit < SHORT_ID_DIGITS; digit += 1) {
      short += (left % radix).toString(36);
      left /= radix;
    }
    if (shortTaskIds.size >= SHORT_TASK_IDS_MAX) shortTaskIds.clear();
    shortTaskIds.set(id, short);
  }
  return short;
}

export function boundedTextOf(value: unknown, maxLength = 100_000): string {
  if (typeof value === 'string') return value.length > maxLength ? `${value.slice(0, maxLength)}\n…truncated` : value;
  let visited = 0;
  try {
    const text =
      JSON.stringify(
        value,
        (_key, nested) => {
          visited += 1;
          if (visited > 2_000) return '…truncated';
          if (typeof nested === 'string' && nested.length > 20_000) return `${nested.slice(0, 20_000)}…`;
          return nested;
        },
        2
      ) || '';
    return text.length > maxLength ? `${text.slice(0, maxLength)}\n…truncated` : text;
  } catch {
    return oneLine(String(value), maxLength);
  }
}

export function desktopToolActivityModeledName(name: unknown, args: unknown): string {
  const surface = formatToolSurface(String(name || 'tool'), args);
  return DESKTOP_TOOL_ACTIVITY_ALIASES.get(surface.normalizedName) ?? String(name || 'tool');
}

/** The tool a call shows as: a `call_tool` bridge request is the tool it runs
 *  (its own arguments, `via: 'call_tool'`); every other call is itself. Every
 *  desktop category, title and argument derivation starts from this. */
export function desktopToolDisplayIdentity(
  name: unknown,
  args: unknown
): { name: string; args: unknown; via?: 'call_tool' } {
  const identity = toolCallDisplayIdentity(name, args) as { name: unknown; args: unknown; via?: 'call_tool' };
  return {
    name: String(identity.name || 'tool'),
    args: identity.args,
    ...(identity.via ? { via: identity.via } : {}),
  };
}

function desktopToolDescribeResult(
  name: unknown,
  args: unknown,
  result: unknown
): { described: string[]; missing: string[]; blocked: string[] } | null {
  if (result == null) return null;
  const identity = desktopToolDisplayIdentity(name, args);
  if (formatToolSurface(identity.name, identity.args).normalizedName !== 'load_tool') return null;
  return bridgeDescribeResult(typeof result === 'string' ? result : boundedTextOf(result));
}

function toolResultText(item: ToolFactsItem): string {
  return [item.result, item.rawResult]
    .filter((value, index, values) => value != null && (index === 0 || value !== values[0]))
    .map(String)
    .join('\n')
    .trim();
}

/** An elapsed time in carried facts: its milliseconds, put in words where the reader's language is known. */
export function deferredElapsed(elapsedMs: number): string {
  return `\uE002${Math.round(elapsedMs)}\uE003`;
}

/** The carried facts of a phone's cut copy, each `deferredElapsed` written by `formatElapsed`
 *  (a marker a truncation split is dropped). */
export function carriedOutputFacts(
  item: ToolFactsItem,
  formatElapsed?: (elapsedMs: number) => string
): Record<string, unknown> | null {
  const facts = asRecord(item[REMOTE_OUTPUT_FACTS_FIELD]);
  if (!facts || !formatElapsed) return facts;
  return Object.fromEntries(
    Object.entries(facts).map(([key, value]) => [
      key,
      typeof value === 'string'
        ? value
            .replace(/\uE002(\d+)\uE003/g, (_match, ms: string) => formatElapsed(Number(ms)))
            .replace(/\uE002\d*\uE003?/g, '')
        : value,
    ])
  );
}

/** `toolOutputBasics` of the row's own output alone. */
export function toolOutputBasicsOf(item: ToolFactsItem): ToolOutputBasics {
  // Only a failed call can be a denial; its text is read only then.
  const text = item.isError ? toolResultText(item) : '';
  const resultValue = item.result ?? item.rawResult;
  return {
    resultStatus: String(resultTerminalStatus(resultValue) || ''),
    hookDenied:
      /^Error:\s*tool\s*"[^"]*"\s*(?:denied by hook|was not approved)\b/im.test(text) ||
      /denied by hook:\s*approval required but no approval UI is available/i.test(text),
    described: desktopToolDescribeResult(item.name, item.args, resultValue),
    foundNothing: isEmptyLookupResult(resultValue),
  };
}

export function toolItemDone(item: ToolFactsItem): boolean {
  return (
    item.completedAt != null ||
    (item.completedCount === undefined
      ? item.result != null || item.rawResult != null
      : Number(item.completedCount) >= (Number(item.count) || 1))
  );
}

const TOOL_ACTIVITY_PROTOCOL_HINT =
  /(?:pass offset:|one window:|to continue|for more|raw source spans|evidence-ref|showing \d+ of|top \d+ of)/i;
const GUIDANCE_ID = /[^)\]\s]*/y;
const GUIDANCE_NUMBER = /\d+/y;
const GUIDANCE_PROMOTED =
  /(?:auto-backgrounded after \d+s|moved to background (?:at timeout|on new user input|on interrupt) after \d+s|moved to background after the \d+s hold|started in the background)/y;
const GUIDANCE_WAIT_WHEN = /use task wait only if (?:no other work remains|you need it now)\./y;
export const TOOL_ACTIVITY_MODEL_INSTRUCTION: Array<Array<string | RegExp>> = [
  ['Retrieve output with task read (task_id: ', GUIDANCE_ID, ') only if it has not already been received.'],
  [GUIDANCE_PROMOTED, '; still running. Its result is delivered automatically when it finishes; ', GUIDANCE_WAIT_WHEN],
  [GUIDANCE_PROMOTED, '; still running. Its result is delivered automatically when it finishes.'],
  [
    'moved to background after ',
    GUIDANCE_NUMBER,
    's because a notification arrived (delivered to you now); still running. Its result is delivered automatically when it finishes.',
  ],
  [
    'moved to background after ',
    GUIDANCE_NUMBER,
    's because a task notification arrived (delivered to you now); still running. Its result is delivered automatically when it finishes; ',
    GUIDANCE_WAIT_WHEN,
  ],
  [
    'moved to background after ',
    GUIDANCE_NUMBER,
    's because a notification arrived (delivered to you now); still running. Its result is delivered automatically when it finishes; ',
    GUIDANCE_WAIT_WHEN,
  ],
  [
    GUIDANCE_PROMOTED,
    '; still running. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
  ],
  [
    GUIDANCE_PROMOTED,
    '; still running — judge from the partial output whether waiting can finish in budget, or diagnose and pursue an alternative.',
  ],
  ['moved to background; still running. Its result is delivered automatically when it finishes.'],
  [
    'auto-backgrounded; still running — judge from the partial output whether waiting can finish in budget, or diagnose and pursue an alternative.',
  ],
  [
    'shell admission wait exceeded ',
    GUIDANCE_NUMBER,
    'ms; queued as background task [task_id: ',
    GUIDANCE_ID,
    '] that starts when an execution slot frees. Completion arrives automatically; call task wait (not task read polling) when the result is due.',
  ],
  [
    'shell admission wait exceeded ',
    GUIDANCE_NUMBER,
    'ms; queued as background task [task_id: ',
    GUIDANCE_ID,
    '] that starts when an execution slot frees. Completion arrives automatically as a notification that starts your next turn; do not poll it with task read.',
  ],
  ['Job still running; ', GUIDANCE_NUMBER, ' new lines.'],
  ['Job still running; ', GUIDANCE_NUMBER, ' new line.'],
  ['Wait ended by new user input; task still running in the background. Handle the new message first.'],
  ['Wait ended by new user input; task still running in the background. Answer the message before any further wait.'],
  [
    'Wait ended because a notification arrived (task_id: ',
    GUIDANCE_ID,
    '); it is delivered to you now. This task (',
    GUIDANCE_ID,
    ') is still running in the background.',
  ],
  [
    'Wait ended because a notification arrived; it is delivered to you now. This task (',
    GUIDANCE_ID,
    ') is still running in the background.',
  ],
  [
    'Wait ended because a task notification arrived (task_id: ',
    GUIDANCE_ID,
    '); it is delivered to you now. This task (',
    GUIDANCE_ID,
    ') is still running in the background.',
  ],
  [
    'Wait ended because a task notification arrived; it is delivered to you now. This task (',
    GUIDANCE_ID,
    ') is still running in the background.',
  ],
  [
    'Wait ended because another background task finished (task_id: ',
    GUIDANCE_ID,
    '); its result is delivered to you now. This task is still running.',
  ],
  [
    'Wait ceiling reached; task still running. Give any requested progress update. Continue independent work or wait again if the result is required.',
  ],
  [
    'Wait ceiling reached again (',
    GUIDANCE_NUMBER,
    ' times); task still running. Check progress (task read output:tail or the log file). If stuck, cancel it; otherwise continue independent work or wait again if the result is required.',
  ],
  [
    'Wait ceiling reached; task still running and its result is delivered automatically. If periodic reports were requested, write the user-facing report now; otherwise continue independent work or end the turn.',
  ],
  [
    'Wait ceiling reached again (',
    GUIDANCE_NUMBER,
    ' times); task still running. Check whether it is progressing (task read output:tail, or the log file) and cancel it if it is stuck; otherwise continue other work — its result is delivered automatically.',
  ],
  [
    'Wait interrupted by new user input; task still running. Handle the new message now and reply to it before waiting on this task again.',
  ],
  [
    'Wait ceiling reached; task still running. If periodic reports were requested, write the user-facing report now, then call task wait for the next interval; otherwise continue independent work or end the turn.',
  ],
  ['(no result body — use read for full output)'],
];
const GUIDANCE_TRUNCATED_MIN = 50;
const GUIDANCE_TRUNCATED_MAX = 80;
const TOOL_ACTIVITY_LEGACY_AGENT_HEADER =
  /^(?:agent task: \S+|agent result(?: [A-Za-z][\w-]*=(?:"[^"]*"|'[^']*'|\S+))*)$/;
const TOOL_ACTIVITY_HEADER_FIELD =
  /^(?:status|type|target|role|agent|preset|model|effort|fast|limits|session|task-id|task_id|surface|operation|label|notification|queueDepth|worker|worker_stage|last_progress|silent_for|watchdog|queued_followups|diagnostic|started|finished|elapsed|reused|protocol|version):\s/;
const TOOL_ACTIVITY_JOB_RUNNING = /^Job still running; /;

function guidanceMatches(parts: Array<string | RegExp>, line: string, truncated: boolean): boolean {
  let position = 0;
  const text = truncated ? line.slice(0, -3) : line;
  for (const part of parts) {
    const rest = text.slice(position);
    if (typeof part === 'string') {
      if (truncated && part.length >= rest.length) return part.startsWith(rest);
      if (!rest.startsWith(part)) return false;
      position += part.length;
      continue;
    }
    part.lastIndex = position;
    const match = part.exec(text);
    if (!match) return false;
    position += match[0].length;
  }
  return !truncated && position === text.length;
}

function isModelInstruction(line: string, summary: boolean): boolean {
  const cut = line.length - 3;
  const truncated = summary && line.endsWith('...') && cut >= GUIDANCE_TRUNCATED_MIN && cut <= GUIDANCE_TRUNCATED_MAX;
  return TOOL_ACTIVITY_MODEL_INSTRUCTION.some(
    (parts) => guidanceMatches(parts, line, false) || (truncated && guidanceMatches(parts, line, true))
  );
}

/** A body line the runtime wrote for the model. "Job still running" is a task
 *  read's whole result (a label), never a line of a body. */
export function toolActivityIsBodyInstruction(line: string): boolean {
  return !TOOL_ACTIVITY_JOB_RUNNING.test(line) && isModelInstruction(line, false);
}

function isGuidanceBody(text: string): boolean {
  const lines = text
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
  return lines.length > 0 && lines.every(toolActivityIsBodyInstruction);
}

/** The text without the lines written for the model and without a legacy
 *  `agent task:` / `agent result` header block; empty when nothing else remains. */
export function toolActivityStripInstructions(text: string, summary = false): string {
  const kept: string[] = [];
  let dropped = false;
  let inHeader = false;
  const lines = text.split('\n');
  for (const [index, line] of lines.entries()) {
    const trimmed = line.trim();
    if (index === 0 && TOOL_ACTIVITY_LEGACY_AGENT_HEADER.test(trimmed)) {
      inHeader = true;
      dropped = true;
      continue;
    }
    if (inHeader) {
      if (TOOL_ACTIVITY_HEADER_FIELD.test(trimmed)) {
        dropped = true;
        continue;
      }
      inHeader = false;
      if (!trimmed) continue;
    }
    if (summary && isModelInstruction(trimmed, true)) {
      dropped = true;
      continue;
    }
    kept.push(line);
  }
  const body = kept.join('\n');
  const cleaned = summary || !isGuidanceBody(body) ? body : '';
  if (!dropped && cleaned === body) return text;
  return cleaned.replace(/\n{3,}/g, '\n\n').trim();
}

function isProtocolLine(line: string): boolean {
  const text = line.trim();
  if (!text) return false;
  if (/^\[arg-guard\]/i.test(text)) return true;
  if (!/^(?:\.{3}\s*)?\[[^\]]*\]$/.test(text)) return false;
  return TOOL_ACTIVITY_PROTOCOL_HINT.test(text);
}

/** Trailing whitespace off, except the TAB that makes a final empty `<n>\t` row a row. */
function trimOutputEnd(text: string): string {
  const trimmed = text.trimEnd();
  return text[trimmed.length] === '\t' && /(?:^|\n)\d+$/.test(trimmed) ? `${trimmed}\t` : trimmed;
}

export function toolActivityCleanOutput(text: string): string {
  if (!text.includes('[')) return text;
  return trimOutputEnd(
    text
      .split('\n')
      .filter((line) => !isProtocolLine(line))
      .join('\n')
  ).trimStart();
}

function formatNonStringOutput(value: unknown): string {
  if (typeof value === 'boolean') return value ? 'Yes' : 'No';
  if (Array.isArray(value) && value.every((entry) => typeof entry === 'string')) {
    return shortMachineId(value.join(', '));
  }
  if (value && typeof value === 'object') {
    try {
      return JSON.stringify(value, null, 2).slice(0, 8_000);
    } catch {
      // Cyclic or non-JSON values fall back to the bounded text serializer.
    }
  }
  return shortMachineId(boundedTextOf(value, 8_000));
}

export function toolActivityOutputText(
  value: unknown,
  formatNonString: (nonString: unknown) => string = formatNonStringOutput
): string {
  if (value == null) return '';
  if (typeof value !== 'string') return formatNonString(value).trimEnd();
  const text = trimOutputEnd(value);
  const trimmed = text.trim();
  if (/^[{[]/.test(trimmed) && trimmed.length <= 256_000) {
    try {
      return JSON.stringify(JSON.parse(trimmed), null, 2).slice(0, 100_000);
    } catch {
      // JSON-looking tool output may still be plain text; preserve it below.
    }
  }
  return trimOutputEnd(boundedTextOf(text, 100_000));
}

function decodePowerShellText(text: string): string {
  if (!text.includes('#< CLIXML') && !text.includes('<Objs')) return text;
  const decode = (value: string) =>
    value
      .replace(/_x([0-9A-Fa-f]{4})_/g, (_, hex: string) => String.fromCharCode(Number.parseInt(hex, 16)))
      .replace(/&lt;/g, '<')
      .replace(/&gt;/g, '>')
      .replace(/&quot;/g, '"')
      .replace(/&apos;/g, "'")
      .replace(/&amp;/g, '&')
      .replace(/\r\n?/g, '\n');
  return text
    .replace(/^#< CLIXML[ \t]*$/gm, '')
    .replace(/<Objs\b[\s\S]*?<\/Objs>/g, (payload) =>
      [...payload.matchAll(/<S S="Error">([\s\S]*?)<\/S>/g)].map((match) => decode(match[1])).join('')
    )
    .replace(/\n{3,}/g, '\n\n');
}

/** Empty `[stdout]` / `[stderr]` labels with nothing under them are noise, and
 *  a lone leading `[stdout]` over one stream labels nothing. Line endings are \n. */
export function toolActivityDropEmptySections(source: string): string {
  const text = decodePowerShellText(source.replace(/\r\n?/g, '\n'));
  const lines = text.split('\n');
  const label = /^\[(?:stdout|stderr)(?: preview)?\]$/;
  const kept = lines.filter((line, index) => {
    if (!label.test(line.trim())) return true;
    const next = lines.slice(index + 1).find((entry) => entry.trim());
    return next !== undefined && !label.test(next.trim());
  });
  const first = kept.findIndex((line) => line.trim());
  const labels = kept.filter((line) => label.test(line.trim()));
  if (first >= 0 && labels.length === 1 && kept[first].trim() === '[stdout]') kept.splice(first, 1);
  return kept.join('\n').replace(/^\n+/, '').trimEnd();
}

export function toolActivityIsCompleted(status: string): boolean {
  return /^(?:completed|complete|done|success|succeeded|checked)$/i.test(status);
}

function statusKey(status: string): string {
  return status
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
}

function plainStatusLabel(status: string): string {
  switch (statusKey(status)) {
    case 'queued':
      return 'Queued';
    case 'running':
      return 'Running';
    case 'completed':
      return 'Completed';
    case 'failed':
      return 'Failed';
    case 'cancelled':
    case 'canceled':
      return 'Cancelled';
    case 'timeout':
    case 'timed_out':
      return 'Timed out';
    case 'pending':
      return 'Pending';
    default:
      return status;
  }
}

/** What the app writes where a run or a read has no output. */
const NO_OUTPUT = /^\((?:no output|no new output|no result body — use read for full output)\)$/;

/** `text`, or nothing where it is only the app's word that there is no output. */
export function toolActivityDropNoOutput(text: string): string {
  return NO_OUTPUT.test(text.trim()) ? '' : text;
}

/** A task's output. The app labels each stream a program wrote, so its own word stands with no label over it. */
function taskOutputBody(text: string): string {
  return toolActivityDropEmptySections(toolActivityDropNoOutput(toolActivityStripInstructions(text)));
}

/** The line the app opens the result of a command it waited for with, where no exit code tells how it ended. */
const SHELL_RUN_END =
  /^Error: \[shell-run-failed\] \[(?:missing exit status|(?:timeout: (\d+)ms)? ?(?:signal: (\w+))? ?(?:cause: (?:timeout|(cancellation)(; process exit not confirmed)?))?)\][^\n]*(?:\n+|$)/;

export interface ShellRunEnd {
  /** What the command printed. */
  output: string;
  timeoutMs: number;
  cancelled: boolean;
  /** It was told to end and has not been seen to. */
  unconfirmed: boolean;
  signal: string;
}

export function shellRunEnd(text: string): ShellRunEnd | null {
  const head = SHELL_RUN_END.exec(text);
  if (!head) return null;
  return {
    output: text.slice(head[0].length),
    timeoutMs: Number(head[1] ?? 0),
    cancelled: Boolean(head[3]),
    unconfirmed: Boolean(head[4]),
    signal: head[2] ?? '',
  };
}

/** An error that only words the state its task has already. */
const STATE_ERROR = /^(?:timed out after \d+ ms|cancelled by task control)$/;

/** The line the app opens a finished command's result with (`exit code: 0, duration: 4.6s`), and the output after it. */
const COMPLETION_LEAD =
  /^(?:exit code: (-?\d+)(?:, duration: ([\d.]+s|\d+m \d+s))?|duration: ([\d.]+s|\d+m \d+s))(?:\n|$)/;

function completionResult(result: string, exitCode: string): { duration: string; output: string } {
  const lead = COMPLETION_LEAD.exec(result);
  if (!lead || (lead[1] !== undefined && lead[1] !== exitCode)) return { duration: '', output: result };
  return { duration: lead[2] ?? lead[3] ?? '', output: result.slice(lead[0].length) };
}

export interface ParsedBackgroundTask {
  source: 'notification' | 'block';
  taskId: string;
  status: string;
  normalizedStatus: string;
  surface: string;
  label: string;
  summary: string;
  command: string;
  shellSummary: boolean;
  /** How long a finished command took, as the app writes it (`4.6s`, `2m 5s`). */
  duration: string;
  error: string;
  code: string;
  signal: string;
  timeout: boolean;
  failed: boolean;
  running: boolean;
  bodyText: string;
}

function plainFailureLine(parsed: ParsedBackgroundTask): string {
  if (parsed.timeout) return 'Timed out';
  if (parsed.code) return `Failed with exit code ${parsed.code}`;
  if (parsed.signal) return `Failed with signal ${parsed.signal}`;
  if (!parsed.normalizedStatus || toolActivityIsCompleted(parsed.normalizedStatus)) return 'Failed';
  return plainStatusLabel(parsed.status);
}

function defaultBackgroundFailureHint(parsed: ParsedBackgroundTask): string {
  if (!parsed.failed) return '';
  if (parsed.source === 'notification') {
    return parsed.shellSummary ? parsed.command || plainFailureLine(parsed) : parsed.summary.trim();
  }
  const shellLabel = !parsed.surface || parsed.surface === 'shell' ? parsed.label : '';
  return shellLabel || plainFailureLine(parsed);
}

/** A failed task never loses its reason: the output, then the explicit error,
 *  and when neither exists the failure in words. */
export function toolActivityFailureBody(body: string, error: string, failure: string): string {
  let text = body;
  const detail = error.trim();
  if (detail && !text.includes(detail)) text = text ? `${text}\n\n${detail}` : detail;
  return text || failure;
}

/** A nonzero numeric exit code as written, else ''. */
function failedExitCode(raw: unknown): string {
  const code = String(raw ?? '').trim();
  return /^-?\d+$/.test(code) && Number(code) !== 0 ? code : '';
}

function notificationTask(notification: Record<string, unknown>): ParsedBackgroundTask {
  const exit = failedExitCode(notification.exitCode);
  const status = String(notification.status || '');
  const normalizedStatus = statusKey(status);
  const summary = String(notification.summary || '');
  const shell = /^Shell task [^(]*\(exit [^)]*\)(?::\s*([\s\S]*))?$/.exec(summary);
  const error = String(notification.error || '');
  const timeout = /^(?:timeout|timed_out)$/.test(normalizedStatus) || /^timed out after \d+ ms$/.test(error);
  // The code of a command the app itself ended is of its own kill.
  const code = shell && (timeout || /^cancell?ed$/.test(normalizedStatus)) ? '' : exit;
  const result = String(notification.result || '');
  const { duration, output } = shell
    ? completionResult(result, String(notification.exitCode ?? '').trim())
    : { duration: '', output: result };
  return {
    source: 'notification',
    taskId: String(notification.taskId || ''),
    status,
    normalizedStatus,
    surface: '',
    label: '',
    summary,
    command: (shell?.[1] || '').trim(),
    shellSummary: Boolean(shell),
    duration,
    error: STATE_ERROR.test(error) ? '' : error,
    code,
    signal: '',
    timeout,
    failed: Boolean(exit) || timeout || normalizedStatus === 'failed',
    running: false,
    bodyText: taskOutputBody(output),
  };
}

function backgroundBlockTask(lines: string[]): ParsedBackgroundTask {
  const meta = new Map<string, string>();
  let index = 1;
  for (; index < lines.length; index += 1) {
    const line = (lines[index] ?? '').trim();
    if (!line) {
      index += 1;
      break;
    }
    const match = /^([a-z0-9_]+):\s*(.*)$/i.exec(line);
    if (!match && toolActivityIsBodyInstruction(line)) continue;
    if (!match) break;
    meta.set(match[1].toLowerCase(), match[2].trim());
  }
  const status = (meta.get('status') || '').toLowerCase();
  const code = failedExitCode(meta.get('exit_code'));
  const normalizedStatus = statusKey(status);
  const timeout = meta.get('timed_out') === 'true' || /^(?:timeout|timed_out)$/.test(normalizedStatus);
  const signal = meta.get('signal') || '';
  const error = meta.get('error') || '';
  return {
    source: 'block',
    taskId: meta.get('task_id') || '',
    status,
    normalizedStatus,
    surface: meta.get('surface') || '',
    label: meta.get('label') || '',
    summary: '',
    command: '',
    shellSummary: false,
    duration: '',
    error: STATE_ERROR.test(error) ? '' : error,
    code,
    signal,
    timeout,
    failed: Boolean(code) || timeout || Boolean(signal) || normalizedStatus === 'failed',
    running: status === 'running',
    bodyText: taskOutputBody(lines.slice(index).join('\n')),
  };
}

/** Pure structured parser for `<task-notification>` and `background task` envelopes. */
export function parseBackgroundTaskEnvelope(text: string): ParsedBackgroundTask | null {
  const notification = parseTaskNotification(text);
  if (notification) return notificationTask(notification);
  const lines = String(shownTaskStart(text)).split('\n');
  if ((lines[0] ?? '').trim() !== 'background task') return null;
  return backgroundBlockTask(lines);
}

/** The closed row's reason: the first line of the error, cut to a short phrase. */
export function toolActivityShortError(error: string): string {
  const first = error.split('\n').find((line) => line.trim()) ?? '';
  const text = first.trim();
  return text.length > 60 ? `${text.slice(0, 59)}…` : text;
}

export function toolActivityErrorSummary(text: string): string {
  const first =
    text
      .split('\n')
      .map((line) => line.trim())
      .find(Boolean) ?? '';
  return oneLine(
    boundedTextOf(first.replace(/^(?:\[(?:error|failed)\]\s*|error\s*:?\s*|failed\s*:?\s*)/i, ''), 180),
    180
  ).trim();
}

/** What a failed foreground command's label reads from its output: its exit
 *  marker's code and its first line that is not a marker, cut to a short phrase. */
export function toolActivityShellFailureFacts(output: string): { exit: string; reason: string } {
  const exit = /^\[exit(?: code)?:\s*(-?\d+)\]/im.exec(output);
  const first = output
    .split('\n')
    .map((line) => line.trim())
    .find((line) => line && !NO_OUTPUT.test(line) && !/^\[[a-z_ ]+(?::[^\]]*)?\]$/i.test(line));
  return { exit: exit?.[1] ?? '', reason: toolActivityShortError(first ?? '') };
}

/** A line git writes between a file's `diff --git` and its first hunk, or in
 *  place of hunks for a binary file. */
const PATCH_FILE_HEADER =
  /^(?:diff --git |index |--- |\+\+\+ |new file mode |deleted file mode |old mode |new mode |similarity index |dissimilarity index |rename from |rename to |copy from |copy to |Binary files .* differ$)/;

/** A unified diff whose every hunk carries the line counts its header states
 *  and whose every other line is a file header. Output cut at a limit fails
 *  this and stays terminal text: an omission marker is neither, and the diff
 *  view cannot draw half a hunk. */
export function isCompletePatch(text: string): boolean {
  if (!/^diff --git /.test(text)) return false;
  let hunks = 0;
  let oldLeft = 0;
  let newLeft = 0;
  for (const line of text.split('\n')) {
    if (!oldLeft && !newLeft) {
      const header = HUNK_HEADER.exec(line);
      if (header) {
        hunks += 1;
        oldLeft = Number(header[1] ?? 1);
        newLeft = Number(header[2] ?? 1);
      } else if (line && !line.startsWith('\\') && !PATCH_FILE_HEADER.test(line)) return false;
      continue;
    }
    if (line.startsWith('+')) newLeft -= 1;
    else if (line.startsWith('-')) oldLeft -= 1;
    else if (line.startsWith(' ') || line === '') {
      oldLeft -= 1;
      newLeft -= 1;
    } else if (!line.startsWith('\\')) return false;
    if (oldLeft < 0 || newLeft < 0) return false;
  }
  return hunks > 0 && !oldLeft && !newLeft;
}

const SHELL_COMMAND_TOOL = /^(?:shell|bash|bash_session|shell_command)$/;
const DIRECTORY_STEP = /^(?:cd|chdir|Set-Location)(?:\s|$)/i;

/** The steps of a simple chain (`&&`, `;`, line breaks), split outside quotes;
 *  null when it pipes, branches (`||`), backgrounds or redirects its output (a
 *  stderr redirect such as `2>&1` stays). */
function commandSteps(command: string): string[] | null {
  const steps: string[] = [];
  let step = '';
  let quote = '';
  for (let i = 0; i < command.length; i += 1) {
    const char = command[i];
    if (quote) {
      step += char;
      if (char === quote) quote = '';
      else if (quote === '"' && (char === '\\' || char === '`')) step += command[++i] ?? '';
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      step += char;
    } else if (char === '\\' || char === '`') {
      step += char + (command[++i] ?? '');
    } else if (char === '&' && command[i + 1] === '&') {
      steps.push(step);
      step = '';
      i += 1;
    } else if (char === ';' || char === '\n') {
      steps.push(step);
      step = '';
    } else if (char === '>' && /(?:^|\s)2$/.test(step)) {
      const duplicate = /^&\d/.exec(command.slice(i + 1))?.[0] ?? '';
      step += char + duplicate;
      i += duplicate.length;
    } else if (char === '|' || char === '&' || char === '>' || char === '<') {
      return null;
    } else {
      step += char;
    }
  }
  if (quote) return null;
  steps.push(step);
  return steps.map((part) => part.trim()).filter(Boolean);
}

/** The git run a shell call's output comes from: its command, or the last
 *  step of a chain whose earlier steps only change directory; '' otherwise. */
function shellGitStep(normalizedName: string, command: string): string {
  if (!SHELL_COMMAND_TOOL.test(normalizedName)) return '';
  const steps = commandSteps(command) ?? [];
  const last = steps.at(-1) ?? '';
  if (!/^git\s/.test(last)) return '';
  return steps.slice(0, -1).every((step) => DIRECTORY_STEP.test(step)) ? last : '';
}

/** A shell call whose output a git run printed. */
export function isGitShellCommand(normalizedName: string, command: string): boolean {
  return Boolean(shellGitStep(normalizedName, command));
}

/** A step's words with their quotes off: single quotes are literal, and a
 *  backslash or backtick escapes the next character inside double quotes and a
 *  backtick does outside them (a bare backslash is a Windows path's). */
function stepWords(step: string): string[] {
  const words: string[] = [];
  let word = '';
  let inWord = false;
  let quote = '';
  for (let i = 0; i < step.length; i += 1) {
    const char = step[i];
    if (quote) {
      if (char === quote) quote = '';
      else if (quote === '"' && (char === '\\' || char === '`')) word += step[++i] ?? '';
      else word += char;
    } else if (/\s/.test(char)) {
      if (inWord) words.push(word);
      word = '';
      inWord = false;
      continue;
    } else if (char === '"' || char === "'") quote = char;
    else if (char === '`') word += step[++i] ?? '';
    else word += char;
    inWord = true;
  }
  if (inWord) words.push(word);
  return words;
}

/** A git step's subcommand, past its global options (`-C <dir>`, `--no-pager`…). */
function gitSubcommand(step: string): string {
  const words = stepWords(step);
  for (let i = 1; i < words.length; i += 1) {
    if (words[i] === '-C' || words[i] === '-c') i += 1;
    else if (!words[i].startsWith('-')) return words[i].toLowerCase();
  }
  return '';
}

const COMMIT_LINE = /^commit [0-9a-f]{7,64}(?:\s|$)/;
const COMMIT_FIELD_LINE = /^(?:Merge|Author|AuthorDate|Commit|CommitDate|Date):\s/;

/** `git show` / `git log -p` output as its commits' header blocks and their
 *  patches; null unless it opens with a commit and every line belongs to a
 *  header block (fields, the indented message, blank lines) or a patch. */
function splitCommitHeaders(text: string): GitPatchOutput | null {
  if (!COMMIT_LINE.test(text)) return null;
  const header: string[] = [];
  const patch: string[] = [];
  let inPatch = false;
  for (const line of text.split('\n')) {
    if (COMMIT_LINE.test(line)) inPatch = false;
    else if (line.startsWith('diff --git ')) inPatch = true;
    if (inPatch) patch.push(line);
    else if (COMMIT_LINE.test(line) || COMMIT_FIELD_LINE.test(line) || line === '' || line.startsWith('    ')) {
      header.push(line);
    } else return null;
  }
  return { header: header.join('\n').trim(), patch: patch.join('\n').replace(/\n+$/, '') };
}

/** A git run's patch, and the commit headers `git show`/`git log -p` print around it. */
export interface GitPatchOutput {
  patch: string;
  header: string;
}

/** The complete patch a git run printed, read from the call's raw result: the
 *  git tool's output, or a shell git run's once its exit marker is off; null
 *  for any other output. Only the final line end goes, since a hunk may end in
 *  a blank context line (a lone space). A shell line cut at its width
 *  (`… [N chars cut] …`) keeps the hunk counts whole but not the line, so it is
 *  no patch either. */
export function gitPatchOutput(normalizedName: string, command: string, rawOutput: unknown): GitPatchOutput | null {
  if (typeof rawOutput !== 'string') return null;
  const text = rawOutput.replace(/\n+$/, '');
  if (normalizedName === 'git') return isCompletePatch(text) ? { patch: text, header: '' } : null;
  const step = shellGitStep(normalizedName, command);
  if (!step) return null;
  const body = text.slice(shellExitHead(text)?.text.length ?? 0);
  if (/ … \[\d+ chars cut\](?: … |$)/m.test(body)) return null;
  if (isCompletePatch(body)) return { patch: body, header: '' };
  const subcommand = gitSubcommand(step);
  const split = subcommand === 'show' || subcommand === 'log' ? splitCommitHeaders(body) : null;
  return split && isCompletePatch(split.patch) ? split : null;
}

/** A shell result's opening exit marker, with the status line the shell puts
 *  right under it when the exit reports a difference or conflict the command
 *  exists to find (`reported`); null when the text opens with no marker. */
export function shellExitHead(text: string): { text: string; code: number; reported: boolean } | null {
  const head = /^\[exit(?: code)?:\s*(-?\d+)\](\n\[outcome:\s*(?:differs|conflicts)\](?:\n|$))?\n*/.exec(text);
  return head ? { text: head[0], code: Number(head[1]), reported: Boolean(head[2]) } : null;
}

/** Whether the opening exit marker stands in the raw result alone: a live result comes without it. */
export function shellExitHeadTaken(item: Pick<ToolFactsItem, 'result' | 'rawResult'>): boolean {
  const { result, rawResult } = item;
  return (
    typeof result === 'string' &&
    typeof rawResult === 'string' &&
    result !== rawResult &&
    shellExitHead(rawResult) !== null
  );
}

/** What a failed command's label reads: its output, or its raw result's when
 *  only that keeps the `[exit code: N]` marker (`shellExitHeadTaken`). */
export function shellFailureOutput(
  rawResult: string,
  outputText: string,
  headTaken: boolean,
  formatNonString?: (nonString: unknown) => string
): string {
  if (!headTaken && (!/^\[exit(?: code)?:\s*-?\d+\]/m.test(rawResult) || /^\[exit(?: code)?:/m.test(outputText))) {
    return outputText;
  }
  return toolActivityCleanOutput(toolActivityOutputText(rawResult, formatNonString))
    .replace(/\r\n?/g, '\n')
    .replace(/[ \t]+$/gm, '');
}

/** Pure extraction of an output body without its task/background envelope and
 *  whether a live background job has no output yet (locale-independent). */
export function extractToolOutputBody(input: {
  normalizedName: string;
  outputText: string;
  backgroundTaskBody: string | null;
  backgroundTaskRunning: boolean;
  restoredNotice: boolean;
}): { outputText: string; waitingForOutput: boolean } {
  const { normalizedName, backgroundTaskBody, backgroundTaskRunning, restoredNotice } = input;
  let { outputText } = input;
  let waitingForOutput = false;
  if (backgroundTaskBody !== null) outputText = backgroundTaskBody;
  else if (TASK_ENVELOPE_TOOLS.test(normalizedName) || restoredNotice) {
    waitingForOutput = /^Job still running; \d+ new lines?\.?$/i.test(outputText.trim());
    outputText = waitingForOutput ? '' : toolActivityStripInstructions(outputText);
  }
  if (backgroundTaskRunning && !outputText.trim()) waitingForOutput = true;
  return { outputText, waitingForOutput };
}

/** Optional locale-aware display formatters injected by the renderer; Main
 *  omits them so `outputFactsOf` stays completely free of `i18n`. */
export interface ToolOutputFactsFormatters {
  formatNonString?: (value: unknown) => string;
  formatBackgroundFailure?: (parsed: ParsedBackgroundTask) => string;
  formatTaskList?: (text: string) => string;
  formatElapsed?: (elapsedMs: number) => string;
}

function deferredTranslation() {
  const parts: DeferredText['parts'] = [];
  const translate = (key: string, original: string, options?: Record<string, unknown>) => {
    parts.push(options ? [key, original, options] : [key, original]);
    return `\uE000${parts.length - 1}\uE001`;
  };
  return { parts, translate };
}

function rawOutputTextForFacts(
  normalizedName: string,
  rawOutput: unknown,
  formatNonString?: (value: unknown) => string
): string {
  if (normalizedName === 'git') return String(rawOutput ?? '').trimEnd();
  return toolActivityCleanOutput(
    toolActivityOutputText(normalizedName === 'read' ? readRowsForDisplay(rawOutput) : rawOutput, formatNonString)
  );
}

function agentTitleForFacts(
  normalizedName: string,
  args: Record<string, unknown>,
  item: ToolFactsItem,
  isAgentResponse: boolean
): string {
  if (normalizedName !== 'agent') return '';
  const resultText = String(item.result ?? item.rawResult ?? '');
  // A call without arguments says no action, least of all the default one: only the agent its result names.
  if (!Object.keys(args).length) return agentNameFromResult(resultText);
  return isAgentResponse ? agentResponseTitle(args, 1, resultText) : agentActionTitle(args, resultText);
}

/** The facts of the row's own output alone, read once by the same code
 *  whichever side runs it (the host compares a cut copy's against the whole one's). */
export function outputFactsOf(
  wireItem: ToolFactsItem,
  nowMs = Date.now(),
  formatters?: ToolOutputFactsFormatters
): ToolOutputFacts {
  const identity = desktopToolDisplayIdentity(wireItem.name, wireItem.args);
  const item: ToolFactsItem = identity.via ? { ...wireItem, name: identity.name, args: identity.args } : wireItem;
  const modeledName = desktopToolActivityModeledName(String(item.name || 'tool'), item.args);
  const surface = formatToolSurface(modeledName, item.args);
  const normalizedName = String(surface.normalizedName);
  const args = asRecord(surface.args) ?? asRecord(item.args) ?? {};
  const done = toolItemDone(item);
  const deferred = deferredTranslation();
  const model = deriveToolCardModel(
    {
      name: modeledName,
      args: item.args,
      result: item.result,
      rawResult: item.rawResult,
      isError: item.isError,
      errorCount: item.errorCount,
      callErrorCount: item.callErrorCount,
      exitErrorCount: item.exitErrorCount,
      count: 1,
      completedCount: done ? 1 : 0,
      startedAt: item.startedAt,
      completedAt: item.completedAt,
      headerFinalized: item.headerFinalized,
      nowMs,
    },
    { translate: deferred.translate, formatElapsed: formatters?.formatElapsed }
  ) as Record<string, unknown>;
  const bodyFallback = String(model.displayedResultBodyText ?? '');
  const rawOutput = item.result ?? bodyFallback ?? item.rawResult;
  const rawOutputText = rawOutputTextForFacts(normalizedName, rawOutput, formatters?.formatNonString);
  const restoredNotice = args.type === 'result';
  const parsedTask =
    parseBackgroundTaskEnvelope(rawOutputText) ??
    (restoredNotice ? parseBackgroundTaskEnvelope(String(item.rawResult ?? '')) : null);
  const failureHint = parsedTask
    ? (formatters?.formatBackgroundFailure ?? defaultBackgroundFailureHint)(parsedTask)
    : '';
  const backgroundTaskBody = parsedTask
    ? toolActivityFailureBody(parsedTask.bodyText, parsedTask.error, failureHint)
    : null;
  let body = extractToolOutputBody({
    normalizedName,
    outputText: rawOutputText,
    backgroundTaskBody,
    backgroundTaskRunning: Boolean(parsedTask?.running),
    restoredNotice,
  }).outputText;
  if (normalizedName === 'task' && formatters?.formatTaskList) body = formatters.formatTaskList(body);
  const text = body.trim();
  let display = model.resultSummaryDisplay;
  let summary = model.resultSummary == null ? null : String(model.resultSummary);
  const rawCause =
    item.isError && summary && /^\[[^\]]*\]$/.test(summary) && typeof item.rawResult === 'string'
      ? String(extractErrorCause(item.rawResult))
      : '';
  if (rawCause) {
    summary = rawCause;
    display = null;
  }
  const failure = oneLine(String(model.headerFailureText || model.detailLine || ''));
  const errorSummary = toolActivityErrorSummary(body);
  const line = oneLine(body);
  const patch = text
    ? gitPatchOutput(normalizedName, typeof args.command === 'string' ? args.command : '', rawOutput)
    : null;
  const labels = [oneLine(summary ?? ''), errorSummary, failure, 'Failed', 'Staged'];
  const labelLine = labels.some((label) => label.toLocaleLowerCase() === line.toLocaleLowerCase()) ? line : '';
  return {
    ...toolOutputBasicsOf(item),
    summary,
    summaryDisplay: display == null ? null : { text: String(display), parts: deferred.parts },
    summaryText: String(model.summaryText || ''),
    terminalStatus: String(model.terminalStatus || ''),
    failure,
    failureInfo: (model.failureInfo ?? model.headerFailure ?? null) as ToolHeaderFailure | null,
    agentResponse: Boolean(model.isAgentResponse),
    agentTitle: agentTitleForFacts(normalizedName, args, item, Boolean(model.isAgentResponse)),
    ...(item.result == null ? { bodyFallback } : {}),
    routine: TOOL_ACTIVITY_ROUTINE_RESULT.test(text),
    image: /^\[image:/i.test(text),
    errorSummary,
    line: labelLine,
    staged: /^staged\b/i.test(text),
    shellFailure: toolActivityShellFailureFacts(
      shellFailureOutput(
        typeof item.rawResult === 'string' ? item.rawResult : '',
        body,
        shellExitHeadTaken(item),
        formatters?.formatNonString
      )
    ),
    patchCounts: patch ? patchLineCounts(patch.patch) : null,
  };
}

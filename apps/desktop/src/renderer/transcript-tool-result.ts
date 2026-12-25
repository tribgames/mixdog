import type { TranscriptItem } from './desktop-types';
import { errorMessageText } from './ErrorNotice';
import { t } from './i18n';
import { localizeCodedError } from './localized-error';
import { asRecord, formatElapsed } from './text-format';
import type { ToolHeaderFailure } from './transcript-tool-core';
import {
  parseBackgroundTaskEnvelope,
  shortMachineId,
  shortTaskId,
  TOOL_ACTIVITY_ROUTINE_RESULT,
  toolActivityCleanOutput,
  toolActivityFailureBody,
  toolActivityIsCompleted,
  toolActivityOutputText as sharedToolActivityOutputText,
  toolActivityShortError,
  toolActivityStripInstructions,
  type ParsedBackgroundTask,
  type ShellRunEnd,
} from '../shared/tool-output-facts';
import {
  TOOL_DETAIL_LABELS,
  toolActivityActionLabel,
  toolActivityCompact,
  toolActivityFieldValue,
  toolActivityFirstText,
  toolActivityInline,
} from './transcript-tool-format';
import { uiTimeUnit } from './ui-format';

export { toolActivityCleanOutput, toolActivityIsCompleted, toolActivityStripInstructions };

export type ToolActivityStructuredKind = 'plan' | 'todos' | 'questions' | '';

function statusKey(status: string): string {
  return status
    .trim()
    .toLowerCase()
    .replace(/[\s-]+/g, '_');
}

/** A task or tool status in the active language; an unknown status stays as the runtime wrote it. */
export function toolStatusLabel(status: string): string {
  switch (statusKey(status)) {
    case 'queued':
      return TOOL_DETAIL_LABELS.queued;
    case 'running':
      return TOOL_DETAIL_LABELS.running;
    case 'completed':
      return TOOL_DETAIL_LABELS.completed;
    case 'failed':
      return TOOL_DETAIL_LABELS.failed;
    case 'cancelled':
    case 'canceled':
      return TOOL_DETAIL_LABELS.cancelled;
    case 'timeout':
    case 'timed_out':
      return TOOL_DETAIL_LABELS.timeout;
    case 'pending':
      return TOOL_DETAIL_LABELS.pending;
    default:
      return status;
  }
}

function normalizeStructuredStatus(status: unknown): string {
  const value = statusKey(String(status || 'pending'));
  if (/^(?:complete|completed|done|success|succeeded|checked)$/.test(value)) return 'completed';
  if (/^(?:active|current|in_progress|inprogress|running)$/.test(value)) return 'in_progress';
  if (/^(?:error|failed|failure)$/.test(value)) return 'failed';
  return value || 'pending';
}

export interface ToolActivityStructuredRow {
  text: string;
  status: string;
  answer?: string;
}

export function toolActivityResultValue(item: TranscriptItem): unknown {
  const value = typeof item.result === 'string' && item.result.trim() ? item.result : (item.result ?? item.rawResult);
  if (typeof value !== 'string') return value;
  const trimmed = value.trim();
  if (!trimmed || !/^[{[]/.test(trimmed)) return value;
  try {
    return JSON.parse(trimmed);
  } catch {
    return value;
  }
}

const ASK_USER_RESULT_PREFIX = 'User has answered your questions: ';

/** A JSON string literal starting at `at`: its value and the index after it. */
function readQuoted(text: string, at: number): [string, number] | null {
  if (text[at] !== '"') return null;
  let end = at + 1;
  while (end < text.length && text[end] !== '"') end += text[end] === '\\' ? 2 : 1;
  if (end >= text.length) return null;
  try {
    return [JSON.parse(text.slice(at, end + 1)) as string, end + 1];
  } catch {
    return null;
  }
}

const ASK_USER_REPLY_LEAD = 'User replied in chat: ';

/** The composer message that answered the question (the runtime leads the
 *  result with `User replied in chat: "<reply>". `) and the result after it. */
export function askUserChatReply(result: string): { reply: string; rest: string } {
  if (!result.startsWith(ASK_USER_REPLY_LEAD)) return { reply: '', rest: result };
  const quoted = readQuoted(result, ASK_USER_REPLY_LEAD.length);
  if (!quoted) return { reply: '', rest: result };
  return { reply: quoted[0], rest: result.slice(quoted[1]).replace(/^\. /, '') };
}

/** The answers in an ask_user result, by question text: the picked labels (as
 *  the runtime joined them) and the typed text. Grammar per question:
 *  `"q"=(no answer)`, `"q"="picked"`, `"q"="typed" (typed)` or
 *  `"q"="picked" + "typed" (typed)`, joined by `; `. */
export function askUserAnswers(result: string): Map<string, { picked: string; typed: string }> {
  const answers = new Map<string, { picked: string; typed: string }>();
  const body = askUserChatReply(result).rest;
  if (!body.startsWith(ASK_USER_RESULT_PREFIX)) return answers;
  result = body;
  const TYPED = ' (typed)';
  let at = ASK_USER_RESULT_PREFIX.length;
  for (;;) {
    const key = readQuoted(result, at);
    if (!key || result[key[1]] !== '=') break;
    at = key[1] + 1;
    let picked = '';
    let typed = '';
    if (result.startsWith('(no answer)', at)) at += '(no answer)'.length;
    else {
      const first = readQuoted(result, at);
      if (!first) break;
      at = first[1];
      if (result.startsWith(' + ', at)) {
        const second = readQuoted(result, at + 3);
        if (!second) break;
        picked = first[0];
        typed = second[0];
        at = second[1] + (result.startsWith(TYPED, second[1]) ? TYPED.length : 0);
      } else if (result.startsWith(TYPED, at)) {
        typed = first[0];
        at += TYPED.length;
      } else picked = first[0];
    }
    answers.set(key[0], { picked, typed });
    if (!result.startsWith('; ', at)) break;
    at += 2;
  }
  return answers;
}

function toolActivityAnswer(result: unknown, question: Record<string, unknown>, index: number, total: number): string {
  const secret = question.is_secret === true || question.isSecret === true;
  if (typeof result === 'string' && askUserChatReply(result).rest.startsWith(ASK_USER_RESULT_PREFIX)) {
    const answer = askUserAnswers(result).get(toolActivityFirstText(question, 'question'));
    return answer ? [answer.picked, answer.typed].filter(Boolean).join(', ') : '';
  }
  const record = asRecord(result);
  const answers = record?.answers ?? record?.answer;
  let value: unknown;
  if (Array.isArray(answers)) value = answers[index];
  else {
    const answerRecord = asRecord(answers);
    const id = toolActivityFirstText(question, 'id');
    value = answerRecord?.[id] ?? answerRecord?.[String(index)];
  }
  if (
    value == null &&
    total === 1 &&
    typeof result === 'string' &&
    result.trim() &&
    !TOOL_ACTIVITY_ROUTINE_RESULT.test(result.trim())
  ) {
    value = result.trim();
  }
  const text = Array.isArray(value)
    ? value
        .map((entry) => toolActivityInline(entry))
        .filter(Boolean)
        .join(', ')
    : toolActivityInline(value);
  if (!text) return '';
  return secret ? '••••••' : text;
}

export function toolActivityStructuredRows(
  normalizedName: string,
  args: Record<string, unknown>,
  result: unknown
): { kind: ToolActivityStructuredKind; rows: ToolActivityStructuredRow[] } {
  if (normalizedName === 'request_user_input' && Array.isArray(args.questions)) {
    const questions = args.questions
      .map((entry) => asRecord(entry))
      .filter((entry): entry is Record<string, unknown> => Boolean(entry));
    return {
      kind: 'questions',
      rows: questions.map((question, index) => {
        const answer = toolActivityAnswer(result, question, index, questions.length);
        return {
          text:
            toolActivityFirstText(question, 'question', 'header', 'text') ||
            t('Question {{value0}}', { value0: index + 1 }),
          status: answer ? 'completed' : 'pending',
          answer,
        };
      }),
    };
  }
  let source: unknown[] = [];
  if (Array.isArray(args.todos)) source = args.todos;
  else if (normalizedName === 'update_plan' && Array.isArray(args.plan)) source = args.plan;
  if (source.length) {
    const kind: ToolActivityStructuredKind = Array.isArray(args.todos) ? 'todos' : 'plan';
    return {
      kind,
      rows: source.map((entry, index) => {
        const record = asRecord(entry) ?? {};
        return {
          text:
            toolActivityFirstText(record, 'content', 'step', 'text', 'title') ||
            (kind === 'todos'
              ? t('Todo {{value0}}', { value0: index + 1 })
              : t('Step {{value0}}', { value0: index + 1 })),
          status: normalizeStructuredStatus(toolActivityFirstText(record, 'status') || 'pending'),
        };
      }),
    };
  }
  return { kind: '', rows: [] };
}

export function toolActivityOutputText(value: unknown): string {
  return sharedToolActivityOutputText(value, (nonString) => toolActivityFieldValue('output', nonString));
}

/** One failure outcome from its normalized parts: fixed chips (status, exit,
 *  signal) and a reason that may be ellipsized ("실패 · SIGKILL · boom"). The
 *  exit only shows when there is no reason; the short id joins at the row. */
interface ToolOutcome {
  label: string;
  reason: string;
}
function toolActivityOutcome(status: string, exit: string, signal: string, reason: string): ToolOutcome {
  return { label: toolActivityCompact([status, reason ? '' : exit, signal, reason]), reason };
}

/** A tool failure reason: a structured code's sentence in the UI language, else the tool's own text as it is. Its
 *  words or an HTTP status are never classified: they are the tool's, not a provider's. */
export function localizeToolFailureReason(error: unknown): string {
  const text = errorMessageText(error);
  if (!text) return '';
  return localizeCodedError(error) || text;
}

/** Localizes a structured tool card failure (`kind`, `reasonKind`, `duration`)
 *  produced by `backgroundTaskFailureStatusParts`, never re-parsing English labels. */
export function localizeToolHeaderFailure(failure: ToolHeaderFailure | null | undefined, rawError?: unknown): string {
  if (!failure) return '';
  let head: string;
  let isTimeout = false;
  switch (failure.kind) {
    case 'cancelled':
      head = t('Cancelled');
      break;
    case 'timeout':
      head = t('Timed out');
      isTimeout = true;
      break;
    case 'stale':
      head = t('Stale');
      break;
    default:
      head = t('Failed');
      break;
  }
  switch (failure.reasonKind) {
    case 'context_too_large':
      return `${head} · ${t('Context too large')}`;
    case 'no_first_response':
      return failure.duration
        ? `${head} · ${t('No first response ({{duration}})', { duration: failure.duration })}`
        : head;
    case 'no_progress':
      return failure.duration ? `${head} · ${t('No progress ({{duration}})', { duration: failure.duration })}` : head;
    default:
      break;
  }
  // The raw error adds only its structured code; the words are the failure's own short reason.
  const classified =
    (rawError !== undefined ? localizeCodedError(rawError) : '') ||
    (failure.reason ? localizeToolFailureReason(toolActivityShortError(failure.reason)) : '');
  if (!classified) return head;
  if (isTimeout && classified === t('The request timed out. Try again.')) return head;
  return `${head} · ${classified}`;
}

/** A failed foreground command: "실패 · fatal: permission denied", or the exit
 *  when the command said nothing. */
export function toolActivityShellFailureLabel(facts: { exit: string; reason: string }, _current: string): ToolOutcome {
  const code = facts.exit && Number(facts.exit) !== 0 ? t('Exit {{code}}', { code: facts.exit }) : '';
  const reason = localizeToolFailureReason(facts.reason);
  return toolActivityOutcome(t('Failed'), code, '', reason);
}

/** "시간 초과 · 1.5초": how the app, or a signal, ended a command the app waited for. */
export function toolActivityRunEndLabel(end: ShellRunEnd): string {
  if (end.cancelled) return toolStatusLabel('cancelled');
  if (!end.timeoutMs) return toolActivityCompact([t('Failed'), end.signal]);
  const limit =
    end.timeoutMs < 60_000 ? toolActivityNoteTime(`${end.timeoutMs / 1000}s`) : formatElapsed(end.timeoutMs);
  return toolActivityCompact([toolStatusLabel('timeout'), limit]);
}

/** A non-zero exit, a timeout or a signal makes a finished task a failure even
 *  when its envelope says "completed"; exit 0 stays silent. */
function toolActivityBackgroundOutcome(parsed: ParsedBackgroundTask): {
  statusLabel: string;
  exit: string;
  failed: boolean;
  outcome: string;
  reason: string;
  code: string;
  signal: string;
  timeout: boolean;
} {
  let statusLabel = toolStatusLabel(parsed.status);
  if (parsed.timeout) statusLabel = toolStatusLabel('timeout');
  else if (parsed.failed && (!parsed.normalizedStatus || toolActivityIsCompleted(parsed.normalizedStatus))) {
    statusLabel = toolStatusLabel('failed');
  }
  const exit = parsed.code ? t('Exit {{code}}', { code: parsed.code }) : '';
  const reason = parsed.failed ? localizeCodedError(parsed.error) || toolActivityShortError(parsed.error) : '';
  return {
    statusLabel,
    exit,
    failed: parsed.failed,
    outcome: toolActivityOutcome(statusLabel, exit, parsed.signal, reason).label,
    reason,
    code: parsed.code,
    signal: parsed.signal,
    timeout: parsed.timeout,
  };
}

/** "종료 코드 2로 실패 · make": the failure in words, built from the parsed parts. */
function toolActivityFailureLine(result: ReturnType<typeof toolActivityBackgroundOutcome>, command: string): string {
  let head = result.statusLabel;
  if (!result.timeout) {
    if (result.code) head = t('Failed with exit code {{code}}', { code: result.code });
    else if (result.signal) head = t('Failed with signal {{signal}}', { signal: result.signal });
  }
  return toolActivityCompact([head, command]);
}

/** Localized fallback failure hint for a parsed background task when both body and error are empty. */
export function toolActivityBackgroundFailureHint(parsed: ParsedBackgroundTask): string {
  if (!parsed.failed) return '';
  const result = toolActivityBackgroundOutcome(parsed);
  if (parsed.source === 'notification') {
    return parsed.shellSummary ? parsed.command || toolActivityFailureLine(result, '') : parsed.summary.trim();
  }
  const shellLabel = !parsed.surface || parsed.surface === 'shell' ? parsed.label : '';
  return shellLabel || toolActivityFailureLine(result, '');
}

/** `- job_… shell/shell running label=…` rows of a task list, one readable line each. */
export function toolActivityLocalizeTaskList(text: string): string {
  if (!/^background tasks:\s*\d+/i.test(text.trim())) return text;
  const surfaceLabel = (surface: string) => {
    if (surface === 'shell') return t('Commands');
    if (surface === 'agent') return t('Agent');
    return surface;
  };
  return text
    .split('\n')
    .map((line) => {
      const count = /^background tasks:\s*(\d+)\s*$/i.exec(line.trim());
      if (count) return t('Background tasks: {{count}}', { count: Number(count[1]) });
      const row = /^- (\S+) ([^\s/]+)\/(\S+) (\S+)(?: label=(.*?))?(?: error=(.*))?$/.exec(line.trim());
      if (!row) return shortMachineId(line);
      const [, id, surface, operation, status, label, error] = row;
      return toolActivityCompact([
        shortTaskId(id),
        surfaceLabel(surface),
        operation === surface ? '' : toolActivityActionLabel(operation),
        toolStatusLabel(status),
        label,
        error,
      ]);
    })
    .join('\n');
}

const NOTE_UNIT_MS: Record<string, number> = { h: 3_600_000, m: 60_000, s: 1_000 };

/** A time as the app writes it into a note (`4.6s`, `2m 5s`, `5m`), in the active language. */
export function toolActivityNoteTime(text: string): string {
  const seconds = /^(\d+(?:\.\d+)?)s$/.exec(text);
  if (seconds) return uiTimeUnit(Number(seconds[1]), 'second');
  const parts = [...text.matchAll(/(\d+)([hms])/g)];
  return formatElapsed(parts.reduce((ms, [, count, unit]) => ms + Number(count) * NOTE_UNIT_MS[unit], 0)) || text;
}

/** What is left to say of a `task` cancel once its row names the task: nothing when it is done, else what still runs.
 *  Null for any other text. */
export function toolActivityCancelReceipt(text: string): string | null {
  const status = /^status: (completed|cancel-pending|cancel-unconfirmed)\ntask_id: \S+\n(cancelled: )?/.exec(text);
  if (!status || (status[1] === 'completed') !== Boolean(status[2])) return null;
  if (status[1] === 'cancel-pending')
    return t('The command has ended, but processes it started are still running. They are being stopped.');
  if (status[1] === 'cancel-unconfirmed') return t('The stop request was sent, but the command has not ended yet.');
  return '';
}

type ToolActivityBackgroundTask = {
  /** The command a finished shell task ran; '' for any other task. */
  command: string;
  /** A finished shell task. */
  completion: boolean;
  meta: string;
  /** `meta` without the task's id. */
  state: string;
  body: string;
  /** The task left nothing to read: `body` is the failure in words, or empty. */
  silent: boolean;
  failed: boolean;
  running: boolean;
  outcome: string;
  reason: string;
};

export function toolActivityBackgroundTask(text: string): ToolActivityBackgroundTask | null {
  const parsed = parseBackgroundTaskEnvelope(text);
  if (!parsed) return null;
  const result = toolActivityBackgroundOutcome(parsed);
  // A shell job still running is "in the background" to the reader; the row's
  // own verb already says it runs.
  const background = parsed.running && parsed.source === 'block' && (!parsed.surface || parsed.surface === 'shell');
  const statusLabel = background ? TOOL_DETAIL_LABELS.background : result.statusLabel;
  const failureHint = toolActivityBackgroundFailureHint(parsed);
  const state = toolActivityCompact([
    result.failed ? result.outcome : statusLabel,
    toolActivityNoteTime(parsed.duration),
  ]);
  return {
    command: parsed.command,
    completion: parsed.shellSummary,
    meta: toolActivityCompact([state, shortTaskId(parsed.taskId)]),
    state,
    body: toolActivityFailureBody(parsed.bodyText, parsed.error, failureHint),
    silent: !toolActivityFailureBody(parsed.bodyText, parsed.error, ''),
    failed: result.failed,
    running: parsed.running,
    outcome: result.outcome,
    reason: result.reason,
  };
}

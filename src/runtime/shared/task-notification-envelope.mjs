// Shared wire format. Scalar fields are escaped; result text is verbatim.
export {
  isInternalRuntimeNotificationText,
  isBracketedShellNotificationEnvelope,
  backgroundTaskHeaderStatus,
} from './tool-execution-contract.mjs';
import { displayShellCommand } from './shell-display.mjs';

function escapeField(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;');
}

function decodeField(value) {
  return value.replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&');
}

function field(name, value) {
  return `<${name}>${escapeField(value)}</${name}>`;
}

export function taskCompletionSummary({ surface = 'tool', id, tag, status, error, detail } = {}) {
  let subject;
  if (surface === 'agent') subject = `Agent "${tag || id}"`;
  else if (surface === 'shell') subject = 'Shell task';
  else subject = `${surface} task`;
  const outcome = status === 'cancelled' || status === 'canceled' ? 'was cancelled' : status || 'completed';
  return `${subject} ${outcome}${status === 'failed' && error ? `: ${error}` : ''}${detail ? ` (${detail})` : ''}`;
}

export function renderTaskCompletionEnvelope({ surface = 'tool', id, tag, status, result = '', error, detail } = {}) {
  return [
    '<task-notification>',
    field('task-id', id),
    tag ? field('tag', tag) : null,
    field('status', status),
    field('summary', taskCompletionSummary({ surface, id, tag, status, detail })),
    result ? `<result>\n${result}\n</result>` : null,
    status === 'failed' && error ? field('error', error) : null,
    '</task-notification>',
  ]
    .filter((line) => line !== null)
    .join('\n');
}

export function renderAgentCompletionEnvelope(options = {}) {
  return renderTaskCompletionEnvelope({ ...options, surface: 'agent' });
}

// The core's `<summary>` only names the task (`Shell task "npm test"`, `Agent "rev" (why)`); its outcome is in the other
// fields. The sentence the cards show, and the tag of an agent named by it. An older summary holds the sentence itself.
function namedTask(fields) {
  const { status, summary } = fields;
  const outcome = status === 'cancelled' ? 'was cancelled' : status;
  const shell = /^Shell task "([\s\S]*)"$/.exec(summary);
  if (shell) {
    const exit = fields['exit-code'] || (status === 'completed' ? '0' : 'n/a');
    return { summary: `Shell task ${outcome} (exit ${exit})${shell[1] ? `: ${shell[1]}` : ''}`, tag: '', exit };
  }
  // The tag field is written where the name in the summary cannot be read back.
  const named = `Agent "${fields.tag}"`;
  const detail = fields.tag && summary.startsWith(named) ? summary.slice(named.length) : null;
  if (detail === '' || (detail?.startsWith(' (') && detail.endsWith(')')))
    return { summary: `${named} ${outcome}${detail}`, tag: fields.tag, exit: '' };
  const row = /^((Agent|Tool call) "([^"]*)")( \([\s\S]*\))?$/.exec(summary);
  if (!row) return { summary, tag: '', exit: fields['exit-code'] || '' };
  const tag = row[2] === 'Agent' && row[3] !== fields['task-id'] ? row[3] : '';
  return { summary: `${row[1]} ${outcome}${row[4] || ''}`, tag, exit: '' };
}

// Parse only the outer fields. A result may itself contain tags (including
// task notifications), so never search its contents for metadata.
export function parseTaskNotification(text) {
  const value = String(text ?? '').trim();
  if (!value.startsWith('<task-notification>\n') || !value.endsWith('\n</task-notification>')) return null;
  let fieldsText = value.slice('<task-notification>\n'.length, -'\n</task-notification>'.length);
  let result = '';
  const start = fieldsText.indexOf('\n<result>\n');
  if (start >= 0) {
    const end = fieldsText.lastIndexOf('\n</result>');
    if (end < start) return null;
    result = fieldsText.slice(start + '\n<result>\n'.length, end);
    fieldsText = fieldsText.slice(0, start) + fieldsText.slice(end + '\n</result>'.length);
  }
  const fields = {};
  for (const match of fieldsText.matchAll(/^<([\w-]+)>([^<]*)<\/\1>$/gm)) {
    fields[match[1]] = decodeField(match[2]);
  }
  if (!fields['task-id'] || !/^(completed|failed|cancelled)$/.test(fields.status || '') || !fields.summary) return null;
  let surface;
  if (fields.summary.startsWith('Agent "')) surface = 'agent';
  else if (fields.summary.startsWith('Shell task ')) surface = 'shell';
  else surface = /^(\S+) task /.exec(fields.summary)?.[1] || 'tool';
  const named = namedTask(fields);
  return {
    taskId: fields['task-id'],
    tag: fields.tag || named.tag,
    surface,
    status: fields.status,
    summary: named.summary,
    result,
    error: fields.error || '',
    exitCode: /^-?\d+$/.test(named.exit) ? Number(named.exit) : null,
    outputFile: fields['output-file'] || '',
  };
}

const START_NOTE =
  /^(?:started in the background|moved to background (?:at timeout|on new user input) after \d+s|moved to background after (?:the \d+s hold|\d+s because a notification arrived \(delivered to you now\)))$/;
const STILL_RUNNING = '; still running. Its result is delivered automatically when it finishes.';
const NOT_AN_ERROR = ' — still running, not an error';
const startNoteLine = (body) =>
  START_NOTE.test(body.split('\n', 1)[0]) ? body.replace(/^[^\n]*/, (line) => line + STILL_RUNNING) : null;
const progressLine = (body) =>
  body.replace(/^\[progress\] [^\n]*/, (line) => (line.endsWith(NOT_AN_ERROR) ? line : line + NOT_AN_ERROR));

// A start note as its card shows it: the sentences the model's text leaves out, the command from the call's own arguments
// and the start time of its card. Any other text, a command's own output among them, comes back as it is.
export function shownTaskStart(text, { command = '', startedAt = 0 } = {}) {
  const gap = text.indexOf('\n\n');
  const lines = (gap < 0 ? text : text.slice(0, gap)).split('\n');
  let body = gap < 0 ? null : text.slice(gap + 2);
  const shown = () => (body === null ? lines.join('\n') : `${lines.join('\n')}\n\n${body}`);
  const queued = lines[0] === 'agent message queued';
  if (queued || lines[0].startsWith('agent task: ')) {
    const at = lines.indexOf('notification: on completion');
    if (at < 0) return text;
    lines[at] =
      `notification: completion ${queued ? 'of the turn that takes this message ' : ''}will be delivered automatically.`;
    return shown();
  }
  const status = lines.indexOf('status: running');
  if (lines[0] !== 'background task' || status < 0) return text;
  const at = lines.findIndex((line) => START_NOTE.test(line));
  if (at < 0) {
    const told = body !== null && lines.includes('surface: tool') ? startNoteLine(body) : null;
    if (told === null) return text;
    body = told;
    return shown();
  }
  lines[at] += STILL_RUNNING;
  if (startedAt > 0 && !lines.some((line) => line.startsWith('started: ')))
    lines.splice(status + 1, 0, `started: ${new Date(startedAt).toISOString()}`);
  const label = String(command ?? '')
    .trim()
    .replace(/\s+/g, ' ')
    .slice(0, 120);
  if (label && !lines.some((line) => line.startsWith('label: '))) lines.splice(status, 0, `label: ${label}`);
  if (body !== null) body = progressLine(body);
  return shown();
}

export function taskNotificationHasBody(text) {
  const parsed = parseTaskNotification(text);
  return parsed ? Boolean(parsed.result || parsed.error) : /\n\s*\n[\s\S]*\S/.test(String(text || ''));
}

// Used for identity across persisted legacy wrappers and current envelopes.
export function taskNotificationId(text) {
  const parsed = parseTaskNotification(text);
  if (parsed) return parsed.taskId;
  const value = String(text ?? '');
  return (
    /^(?:> )?(?:\[?task_id:|agent task:)\s*([^\s\]]+)/im.exec(value)?.[1] ||
    /^Async \S+ task (\S+) /i.exec(value)?.[1] ||
    ''
  );
}

// The full command is already visible in the start response / task record;
// the envelope only needs an identifying prefix. Flatten whitespace and cap
// so multi-line commands do not re-echo hundreds of chars per notification.
function compactCommand(command) {
  if (!command) return null;
  const flat = displayShellCommand(command).replace(/\s+/g, ' ').trim();
  return flat.length > 160 ? `${flat.slice(0, 160)}…` : flat;
}

export function renderShellCompletionEnvelope({
  jobId,
  status,
  exitCode = null,
  command = null,
  summary = null,
  stdoutPreview = null,
  stderrPreview = null,
  mergeStderr = false,
  outputFile = null,
  error = null,
  result = null,
} = {}) {
  // `<exit-code>` is the verdict; a completed run with a non-zero exit is the
  // command's own result, so no explanatory banner is added to the body.
  const normalizedStatus = status === 'canceled' ? 'cancelled' : String(status || '').toLowerCase();
  const bodySections = [
    summary ? `Summary: ${summary}` : null,
    stdoutPreview ? `\n[stdout preview]\n${stdoutPreview}` : null,
    mergeStderr !== true && stderrPreview ? `\n[stderr preview]\n${stderrPreview}` : null,
  ].filter((l) => l !== null);
  const body = result ?? bodySections.join('\n');
  const commandText = compactCommand(command);
  const summaryText = shellCompletionInstruction({ jobId, status: normalizedStatus, exitCode });
  return [
    '<task-notification>',
    field('task-id', jobId),
    field('status', normalizedStatus),
    exitCode !== null ? field('exit-code', exitCode) : null,
    field('summary', `${summaryText}${commandText ? `: ${commandText}` : ''}`),
    outputFile ? field('output-file', outputFile) : null,
    body ? `<result>\n${body}\n</result>` : null,
    normalizedStatus === 'failed' && error ? field('error', error) : null,
    '</task-notification>',
  ]
    .filter((line) => line !== null)
    .join('\n');
}

export function renderShellCompletionNotice(options) {
  return renderShellCompletionEnvelope({
    ...options,
    summary: null,
    stdoutPreview: null,
    stderrPreview: null,
    result: `Retrieve output with task read (task_id: ${options.jobId}) only if it has not already been received.`,
  });
}

export function shellCompletionInstruction({ jobId, status, exitCode = null } = {}) {
  return taskCompletionSummary({
    surface: 'shell',
    id: jobId,
    status,
    detail: `exit ${exitCode === null ? 'n/a' : exitCode}`,
  });
}

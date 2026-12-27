import { backgroundTaskFailureStatusParts, isBackgroundErrorOnlyBody } from '../err-text.mjs';
import { formatElapsed } from '../time-format.mjs';
import { titleizeAgentName } from './agent-surface.mjs';
import { displayTerminalStatus, prefixElapsed } from './terminal-status.mjs';
import { parseTaskNotification } from '../../shared/task-notification-envelope.mjs';
import { taskControlLabel } from '../tool-work-units.mjs';
import { truncateToolText } from '../tool-primitives.mjs';
import { ALREADY_GIVEN_LINE_RE } from '../tool-result-summary.mjs';

// Surfaces whose background task renders as a Shell job.
const SHELL_TASK_SURFACES = new Set(['shell', 'bash', 'bash_session', 'shell_command', 'task']);
const BACKGROUND_TASK_TOOL_NAMES = new Set(['web_search', 'web_fetch', 'explore', 'media', ...SHELL_TASK_SURFACES]);

export function isBackgroundTaskTool(normalizedName) {
  return BACKGROUND_TASK_TOOL_NAMES.has(String(normalizedName || '').toLowerCase());
}

export function isLiveTaskStatus(status) {
  return /^(running|pending|queued)$/i.test(status || '');
}

function parseBackgroundTaskResult(value) {
  const text = String(value || '').trim();
  if (!text) return null;
  const notification = parseTaskNotification(text);
  if (notification) {
    return {
      taskId: notification.taskId,
      surface: notification.surface,
      operation: '',
      label: notification.tag,
      status: notification.status,
      startedAt: '',
      finishedAt: '',
      body: notification.result,
      error: notification.error,
      hasResponse: Boolean(notification.result) && !isBackgroundErrorOnlyBody(notification.result, notification.error),
    };
  }
  return parseHeadedBackgroundTask(text);
}

function parseHeadedBackgroundTask(text) {
  const allLines = text.split('\n');
  const start = allLines.findIndex((line) => line.trim() === 'background task');
  if (start < 0) return null;
  const rest = allLines.slice(start + 1);
  const blank = rest.findIndex((line) => !line.trim());
  const headLines = blank >= 0 ? rest.slice(0, blank) : rest;
  const after =
    blank >= 0
      ? rest
          .slice(blank + 1)
          .join('\n')
          .trim()
      : '';
  const body = ALREADY_GIVEN_LINE_RE.test(after) ? '' : after;
  const fields = {};
  for (const line of headLines) {
    const match = /^([a-zA-Z][\w-]*):\s*(.*)$/.exec(line.trim());
    if (match) fields[match[1].toLowerCase()] = match[2].trim();
  }
  const status = String(fields.status || '').toLowerCase();
  const error = fields.error || '';
  return {
    taskId: fields.task_id || fields.taskid || '',
    surface: fields.surface || '',
    operation: fields.operation || '',
    label: fields.label || '',
    status,
    startedAt: fields.started || fields.startedat || '',
    finishedAt: fields.finished || fields.finishedat || '',
    body,
    error,
    hasResponse: Boolean(body) && !isBackgroundErrorOnlyBody(body, error) && !isLiveTaskStatus(status),
  };
}

function backgroundTaskMetaFromArgs(args = {}) {
  const taskId = String(args.task_id || args.taskId || '').trim();
  if (!taskId) return null;
  return {
    taskId,
    surface: args.surface || '',
    operation: args.operation || '',
    label: args.label || '',
    status: String(args.status || '').toLowerCase(),
    startedAt: args.startedAt || args.started || '',
    finishedAt: args.finishedAt || args.finished || '',
    error: args.error || '',
    type: args.action || args.type || '',
    body: '',
    hasResponse: false,
  };
}

export function resolveBackgroundTaskMeta(parsedArgs = {}, resultText = '') {
  const parsed = parseBackgroundTaskResult(resultText);
  if (parsed) {
    if (!parsed.error && parsedArgs?.error) parsed.error = parsedArgs.error;
    if (!parsed.status && parsedArgs?.status) parsed.status = String(parsedArgs.status).toLowerCase();
    if (!parsed.surface && parsedArgs?.surface) parsed.surface = parsedArgs.surface;
    return parsed;
  }
  return backgroundTaskMetaFromArgs(parsedArgs);
}

export function backgroundTaskElapsed(meta = {}, fallback = '', format = formatElapsed) {
  const startedMs = Date.parse(meta.startedAt || '');
  const finishedMs = Date.parse(meta.finishedAt || '');
  if (Number.isFinite(startedMs) && Number.isFinite(finishedMs) && finishedMs >= startedMs) {
    const elapsedMs = finishedMs - startedMs;
    return elapsedMs >= 1000 ? format(elapsedMs) : '';
  }
  return fallback || '';
}

// The tools whose call can go on in the background, as their own cards name them.
const BACKGROUND_CALL_DISPLAY_NAMES = new Map([
  ['web_search', 'Web Search'],
  ['web_fetch', 'Fetch'],
  ['explore', 'Explore'],
  ['media', 'Media'],
]);

function backgroundTaskDisplayName(normalizedName, meta = {}) {
  const surface = String(meta.surface || normalizedName || '').toLowerCase();
  // A call moved to the background is a row of the `tool` surface: its card names the tool.
  const called = surface === 'tool' ? String(normalizedName || '').toLowerCase() : surface;
  if (BACKGROUND_CALL_DISPLAY_NAMES.has(called)) return BACKGROUND_CALL_DISPLAY_NAMES.get(called);
  if (SHELL_TASK_SURFACES.has(surface)) return 'Shell';
  return titleizeAgentName(surface || normalizedName || 'Task');
}

// Task control keeps its own verb: list/read/cancel act on a task, whatever
// surface (shell, web search, agent) the task belongs to.
export function taskControlTitle(normalizedName, args = {}, kind = '') {
  const title = String(normalizedName || '').toLowerCase() === 'task' ? taskControlLabel(args) : '';
  if (title !== 'Stop background task') return title;
  if (kind === 'command') return 'Stop command';
  return kind === 'agent' ? 'Stop agent' : title;
}

const TASK_KIND_OF_SURFACE = new Map([
  ['shell', 'command'],
  ['agent', 'agent'],
  ['tool', 'tool'],
]);

/** What a `task` call's own result tells of the task it names: its kind (`command`, `agent`, `tool`) and its words. */
function taskToldByResult(result) {
  const [head] = String(result || '').split('\n\n', 1);
  const field = (name) => new RegExp(`^${name}: (.*)$`, 'm').exec(head)?.[1].trim() ?? '';
  if (head.startsWith('background task\n')) {
    const label = truncateToolText(field('tag') || field('label'));
    return { kind: TASK_KIND_OF_SURFACE.get(field('surface')) ?? '', label };
  }
  // Only a command's stop can be left pending or unconfirmed.
  if (/^status: cancel-(?:pending|unconfirmed)\ntask_id: /.test(head)) return { kind: 'command', label: '' };
  const cancelled = /^status: completed\ntask_id: (.*)\ncancelled: (\w+)\//.exec(head);
  if (!cancelled) return { kind: '', label: '' };
  const kind = TASK_KIND_OF_SURFACE.get(cancelled[2]) ?? '';
  // The answer repeats the name the call gave: the agent's tag, or the id the app made for its task.
  const tagged = kind === 'agent' && !cancelled[1].startsWith('task_agent_');
  return { kind, label: tagged ? truncateToolText(cancelled[1]) : '' };
}

/** The task a `task` call names: as the call that started it gave it (`startedTask`), else as the result tells. */
export function namedTask(started, result) {
  const told = taskToldByResult(result);
  return { kind: String(started?.kind || told.kind), label: String(started?.label || told.label) };
}

export function backgroundTaskResultTitle(normalizedName, meta = {}) {
  const display = backgroundTaskDisplayName(normalizedName, meta);
  if (display === 'Shell') return 'Shell output';
  if (display === 'Web Search') return 'Web Search results';
  return `${display} response`;
}

export function backgroundTaskActionTitle(normalizedName, meta = {}) {
  const display = backgroundTaskDisplayName(normalizedName, meta);
  if (/^queued$/i.test(meta.status || '')) return `Queued ${display}`;
  if (isLiveTaskStatus(meta.status)) {
    return String(meta.type || '').toLowerCase() === 'progress' ? `${display} progress` : `Started ${display}`;
  }
  if (meta.hasResponse) return backgroundTaskResultTitle(normalizedName, meta);
  return `${display} status`;
}

export function backgroundTaskFailureInfo(meta = {}, parsedArgs = {}) {
  const status = meta.status || parsedArgs?.status;
  const error = meta.error || parsedArgs?.error;
  if (!error) return null;
  const surface = meta.surface || parsedArgs?.surface || '';
  return backgroundTaskFailureStatusParts(status, error, { surface });
}

export function backgroundTaskFailureDetail(meta = {}, parsedArgs = {}) {
  return backgroundTaskFailureInfo(meta, parsedArgs)?.label ?? '';
}

export function backgroundTaskDetail(meta = {}, elapsed = '') {
  const parts = [];
  const status = /^queued$/i.test(meta.status || '') ? 'Queued' : displayTerminalStatus(meta.status);
  if (status) parts.push(status);
  const firstBodyLine =
    String(meta.body || '')
      .split('\n')
      .map((line) => line.trim())
      .find(Boolean) || '';
  if (firstBodyLine && isLiveTaskStatus(meta.status)) parts.push(firstBodyLine);
  return prefixElapsed(parts.join(' · '), elapsed);
}

export function isBackgroundTaskResponseArgs(normalizedName, args = {}) {
  if (!isBackgroundTaskTool(normalizedName)) return false;
  const type = String(args?.action || args?.type || '').toLowerCase();
  const status = String(args?.status || '').toLowerCase();
  if (isLiveTaskStatus(status)) return false;
  return (
    type === 'result' ||
    type === 'completion' ||
    (/^(completed|cancelled|canceled)$/i.test(status) && Boolean(args?.task_id))
  );
}

/** The card is about a background task, by its own arguments: a task tool's call, or a report naming the task. The
 *  envelope in a call's result only says that the call went on in the background. */
export function isBackgroundTaskReport(normalizedName, args = {}) {
  return (
    String(normalizedName || '').toLowerCase() === 'task' ||
    Boolean(args?.task_id || args?.taskId) ||
    isBackgroundTaskResponseArgs(normalizedName, args)
  );
}

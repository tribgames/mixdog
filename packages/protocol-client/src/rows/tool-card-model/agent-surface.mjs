import { ALREADY_GIVEN_LINE_RE, ENVELOPE_TAG_LINE_RE } from '../tool-result-summary.mjs';
import { titleWord } from '../tool-primitives.mjs';
import { backgroundTaskFailureStatusParts } from '../err-text.mjs';
import { parseTaskNotification } from '../../shared/task-notification-envelope.mjs';
import { leadingResultBlock } from '../tool-status.mjs';

export function isAgentTool(normalizedName) {
  return normalizedName === 'agent';
}

export const SKILL_SURFACE_NAMES = new Set(['skill', 'skill_execute', 'skill_view', 'skills_list', 'use_skill']);

const AGENT_DISPLAY_NAMES = new Map([
  ['maintainer', 'Maintainer'],
  ['worker', 'Worker'],
  ['heavy-worker', 'Heavy Worker'],
  ['reviewer', 'Reviewer'],
]);

export function titleizeAgentName(value) {
  const text = String(value || '').trim();
  if (!text) return '';
  const key = text.toLowerCase().replace(/[\s_]+/g, '-');
  if (AGENT_DISPLAY_NAMES.has(key)) return AGENT_DISPLAY_NAMES.get(key);
  return text.replace(/[_-]+/g, ' ').split(/\s+/).filter(Boolean).map(titleWord).join(' ');
}

/** The tag of the agent a call names, as its arguments give it, else as its result does; '' when neither tells. */
export function agentCallTag(args, resultText = '') {
  const own = String(args?.tag || '').trim();
  if (own) return own;
  const text = String(resultText || '').trim();
  const told = /^(?:tag: (.+)|target: (.+?)(?: sess_\S+)?)$/m.exec(leadingResultBlock(text));
  const tag = (told?.[1] ?? told?.[2] ?? parseTaskNotification(text)?.tag ?? '').trim();
  return tag === '-' ? '' : tag;
}

const AGENT_CALL_TITLES = new Map([
  ['spawn', 'Agent call'],
  ['send', 'Agent call'],
  ['cancel', 'Stop agent'],
  ['close', 'Stop agent'],
  ['list', 'List agents'],
  ['status', 'Check agent status'],
  ['read', 'Check agent result'],
  ['cleanup', 'Clean up agents'],
  ['integrate', 'Merge agent changes'],
]);
// A response is a completion notification (envelope or explicit result type);
// status/read checks never become one, whatever text their result carries.
export function isAgentResponseResult(args, resultText) {
  if (String(args?.action || args?.type || '').toLowerCase() === 'result') return true;
  return Boolean(parseTaskNotification(String(resultText || '').trim()));
}

/** What a call of the agent tool did, whoever the agent was (`agentCallTag`); '' for an action without a title. */
export function agentCallTitle(args, resultText = '', count = 1) {
  if (isAgentResponseResult(args, resultText)) return count > 1 ? `${count} agent replies` : 'Agent reply';
  // The runtime treats an omitted action/type as "spawn".
  return AGENT_CALL_TITLES.get(String(args?.action || args?.type || 'spawn').toLowerCase()) ?? '';
}
const BRIDGE_ENVELOPE_HEAD_FIELD_RE =
  /^(?:agent task|background task|agent message queued\b|agent close:|task_id|surface|operation|label|status|type|target|agent|preset|model|effort|fast|limits|started|finished|error|notification|queueDepth):?\s*/i;

function isBridgeEnvelope(text) {
  return (
    /^(?:agent task:|background task\b|agent message queued\b|agent close:)/i.test(text) ||
    /^(?:agents|tasks):\s*\d/i.test(text) ||
    /^\(no agents or tasks\)$/i.test(text) ||
    (/^task_id:\s*\S+/im.test(text) && /^(?:surface|operation|status):\s*/im.test(text))
  );
}

/** True when a bridge envelope carries a line the model actually authored. */
function envelopeHasResponseLine(text) {
  let sawBlank = false;
  for (const line of text.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) {
      sawBlank = true;
      continue;
    }
    if (/^agent result\b/i.test(trimmed)) continue;
    if (/^(?:undefined|null)$/i.test(trimmed)) continue;
    if (ENVELOPE_TAG_LINE_RE.test(trimmed) || ALREADY_GIVEN_LINE_RE.test(trimmed)) continue;
    if (!sawBlank && BRIDGE_ENVELOPE_HEAD_FIELD_RE.test(trimmed)) continue;
    if (!sawBlank && /^(?:agents|tasks):\s*/i.test(trimmed)) continue;
    if (/^\(no agents or tasks\)$/i.test(trimmed)) continue;
    if (!sawBlank && /^-\s+\S+/i.test(trimmed)) continue;
    return true;
  }
  return false;
}

export function hasAgentResponseResult(value) {
  const text = String(value || '').trim();
  if (!text) return false;
  const notification = parseTaskNotification(text);
  if (notification) return Boolean(notification.result);
  if (/^(?:undefined|null)$/i.test(text)) return false;
  if (
    /^status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled)(?:\s*·\s*task_id:\s*\S+)?$/i.test(text)
  )
    return false;
  if (!isBridgeEnvelope(text)) return true;
  return envelopeHasResponseLine(text);
}

export function agentTerminalFailureInfo(status, isError, error = '') {
  return isError && error ? backgroundTaskFailureStatusParts(status, error, { surface: 'agent' }) : null;
}

export function agentTerminalDetail(status, isError, elapsed, error = '') {
  const failureDetail = agentTerminalFailureInfo(status, isError, error)?.label ?? '';
  if (failureDetail) return failureDetail;
  const s = String(status || '').toLowerCase();
  let word = '';
  if (/cancel/.test(s)) word = 'Cancelled';
  else if (/error|fail|killed|timeout/.test(s) || isError) word = 'Failed';
  else if (/done|success|complete|closed/.test(s)) word = 'Finished';
  // Unified ` · <time>` convention (previously "Finished after 12s").
  if (!word) return '';
  return elapsed ? `${word} · ${elapsed}` : word;
}

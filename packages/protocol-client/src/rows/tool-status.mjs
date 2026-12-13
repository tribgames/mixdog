export function normalizeToolTerminalStatus(value) {
  const raw = String(value || '')
    .trim()
    .toLowerCase();
  if (!raw) return '';
  if (/^(running|pending|queued|in_progress|in-progress)$/.test(raw)) return 'running';
  if (/^(completed|complete|done|success|succeeded|ok)$/.test(raw)) return 'completed';
  if (/^(failed|fail|error|errored|timeout|timed_out|killed)$/.test(raw)) return 'failed';
  // Task control answers `cancel-unconfirmed` when a delivered cancel's process exit is unconfirmed.
  if (/^(cancelled|canceled|cancel|cancel[-_ ]unconfirmed|cancel[-_ ]pending|cancelling|canceling)$/.test(raw))
    return 'cancelled';
  if (/^outcome[-_ ]unknown$/.test(raw)) return 'outcome-unknown';
  if (/^(denied|deny|refused|rejected)$/.test(raw)) return 'denied';
  return '';
}

export function leadingResultBlock(text) {
  const lines = String(text || '').split('\n');
  let index = 0;
  if (/^\[tool output offloaded:/i.test(String(lines[0] || '').trim())) {
    index = 1;
    while (index < lines.length && !lines[index].trim()) index += 1;
  }
  const block = [];
  for (; index < lines.length && lines[index].trim(); index += 1) block.push(lines[index]);
  return block.join('\n');
}

// The user taking over the browser/desktop, or the session cancelling a
// computer command, stops the call on purpose; it is not a failed invocation.
const USER_CONTROL_CANCELLATION_RE =
  /^(?:Error:\s*)?(?:Browser command interrupted by local user input\.|computer_session_aborted:|computer_user_control_active:)/i;

export function isUserControlCancellation(text) {
  return USER_CONTROL_CANCELLATION_RE.test(String(text || '').trimStart());
}

// A non-zero exit the tool itself marked as a signal (search no-match, a
// `git diff --exit-code` difference, a `git merge-tree` conflict report) rather
// than a command failure.
export function hasBenignExitOutcome(text) {
  return /^\[outcome:\s*(?:no-match|no-change|conflicts)\]\s*$/im.test(String(text || ''));
}

// `hasBenignExitOutcome` of a shell result: a `differs` or `conflicts` outcome
// counts only as the status line the shell appends right after its
// `[exit code: N]` line, never as text a program printed; a no-match or
// no-change reads as before.
export function hasShellExitOutcome(text) {
  const lines = leadingResultBlock(text).split('\n');
  const exit = lines.findIndex((line) => /\[exit code:\s*\d+\]$/.test(line.trim()));
  const status = exit < 0 ? '' : String(lines[exit + 1] ?? '').trim();
  return (
    /^\[outcome:\s*(?:no-match|no-change|conflicts|differs)\]$/.test(status) ||
    /^\[outcome:\s*(?:no-match|no-change)\]\s*$/im.test(String(text || ''))
  );
}

// The status a task/bridge envelope reports in its leading block. A `<status>`
// tag only counts when the result opens with the envelope's own tags.
const ENVELOPE_TAG_HEAD_RE = /^<(?:task-notification|task-id|tool-use-id|output-file|status)[\s>]/i;

export function toolResultEnvelopeStatus(text) {
  const head = leadingResultBlock(String(text || ''));
  if (ENVELOPE_TAG_HEAD_RE.test(head.trimStart())) {
    const tagged = head.match(/<status[^>]*>([\s\S]*?)<\/status>/i)?.[1]?.trim();
    if (tagged) return normalizeToolTerminalStatus(tagged);
  }
  const bracketed = head.match(/^\[status:\s*([^\]]*)\]/im)?.[1]?.trim();
  if (bracketed) return normalizeToolTerminalStatus(bracketed);
  const inline = head.match(/^(?:status|state):\s*([^\s·,;]+)/im)?.[1]?.trim();
  return normalizeToolTerminalStatus(inline);
}

/** How a body the runtime itself writes says its call was cut short (current +
 *  legacy): `interrupted` in so many words, `cancelled` for the bare word a
 *  cancel action also answers when it did its work, '' for any other body. */
export function toolResultStopKind(text) {
  const body = String(text || '');
  if (isUserControlCancellation(body)) return 'interrupted';
  const trimmed = body.trim();
  if (/^(?:cancelled|canceled)$/i.test(trimmed)) return 'cancelled';
  if (
    /^(?:interrupted by (?:user|process restart)|tool execution aborted|\[tool execution was interrupted\])$/i.test(
      trimmed
    )
  ) {
    return 'interrupted';
  }
  if (/^the user doesn't want to proceed with this tool use\b/i.test(trimmed)) return 'interrupted';
  return '';
}

/** Bodies the runtime itself writes when a call is stopped or aborted. */
export function toolResultControlStatus(text) {
  return toolResultStopKind(text) ? 'cancelled' : '';
}

/** A call whose own work is a cancel: `task cancel`, `run.cancel`, `cancel_quota_resume`. */
export function isCancelAction(args) {
  const a = args && typeof args === 'object' ? args : {};
  return [a.action, a.type, a.op].some((value) => /(?:^|[._-])cancel(?:$|[._-])/i.test(String(value ?? '')));
}

/** Whether a call whose result says "cancelled" was itself stopped. A command,
 *  an errored call and an explicit interruption were, whatever the call asked
 *  for; the bare word is a stop unless the call's own work is a cancel, which
 *  answers it when that work is done. A status an envelope reports is the
 *  job's, not the call's. */
export function cancelledCallWasStopped(text, { args, errored = false, command = false } = {}) {
  if (errored || command) return true;
  const kind = toolResultStopKind(text);
  if (kind !== 'cancelled') return kind === 'interrupted';
  return !isCancelAction(args);
}

export function toolResultTerminalStatus(text) {
  return toolResultEnvelopeStatus(text) || toolResultControlStatus(text);
}

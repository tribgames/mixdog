import { presentErrorText } from './err-text.mjs';

export function toolErrorDisplay(value, surface = 'tool', { providerLabel } = {}) {
  const text = presentErrorText(value, { surface, providerLabel });
  if (
    /^(?:Search failed|Fetch failed|No first response|No progress|Cancelled|The .+ went stale|(?:Web search agent|Agent|Tool|Request) (?:stopped|was cancelled))/i.test(
      text
    )
  ) {
    return text;
  }
  return /^error\s*:/i.test(text) ? text : `Error: ${text}`;
}

export function stripShellExitHeader(text) {
  const body = String(text ?? '');
  return body.replace(
    /(^|\n)(?:(?:Error:\s*)?\[shell-run-failed\]\s*)?\[exit code:\s*\d+\][^\n]*(?:\n\[outcome:\s*(?:differs|conflicts)\](?:\n|$))?\n{0,2}(?:\[outcome:\s*(?:no-match|no-change)\]\n{0,2})?(?:\[completed:[^\n]*\]\n{0,2})?/i,
    '$1'
  );
}

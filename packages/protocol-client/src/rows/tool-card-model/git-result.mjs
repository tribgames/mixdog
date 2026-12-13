import { hasBenignExitOutcome } from '../tool-status.mjs';

/** The tools whose results follow the git tool's text contract: the `worktree`
 *  tool answers as the git tool's worktree action did. */
export const GIT_RESULT_TOOLS = new Set(['git', 'worktree']);

// Only command result headers, not arbitrary lines in a patch, carry exits.
export function gitResultExitCode(text) {
  const match = /(?:^(?:## [^\n]+\n)?|\n## [^\n]+\n)exit ([1-9]\d*)\r?(?:\n|$)/.exec(String(text ?? ''));
  return match ? Number(match[1]) : null;
}

export function gitResultError(text) {
  return /(?:^|\n)error: command failed: [^\n]+|^error: [^\n]+/.exec(String(text ?? ''))?.[0].trim() || '';
}

// A tool error fails the call; a git process that ran and exited non-zero is
// a command exit, like the shell's, unless the tool marked the exit a signal.
export function gitTerminalStatus(text) {
  if (gitResultError(text)) return 'failed';
  if (gitResultExitCode(text) !== null && !hasBenignExitOutcome(text)) return 'exit';
  return '';
}

// Codes that ask the user to decide (carry or leave the project folder's
// changes, confirm a large repository): a question for them, not a failure.
const WORKTREE_QUESTION_CODES = new Set(['WORKTREE_DIRTY_CHOICE', 'WORKTREE_LARGE_REPO_CONFIRM']);

/** The worktree tool's coded refusal, `{ok:false, code, error}`, which it
 *  answers on a call that went through; null for any other result. */
export function worktreeRefusal(text) {
  const body = String(text ?? '').trim();
  if (!body.startsWith('{')) return null;
  let parsed;
  try {
    parsed = JSON.parse(body);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== 'object' || parsed.ok !== false) return null;
  const code = typeof parsed.code === 'string' ? parsed.code : '';
  const error = typeof parsed.error === 'string' ? parsed.error.trim() : '';
  return { code, error, question: WORKTREE_QUESTION_CODES.has(code) };
}

/** The terminal status a git-contract result names, '' for none. Only the
 *  worktree tool's refusals fail the call; the old git tool's worktree action
 *  never read them. */
export function gitResultTerminalStatus(normalizedName, text) {
  if (normalizedName === 'worktree') {
    const refusal = worktreeRefusal(text);
    if (refusal) return refusal.question ? '' : 'failed';
  }
  return GIT_RESULT_TOOLS.has(normalizedName) ? gitTerminalStatus(text) : '';
}

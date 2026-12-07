// A worktree code is framed into its message (worktreeErrorWithCode) because Electron hands the page only the message;
// every other code is returned by the IPC wrapper as an envelope (ipcErrorEnvelope).
import type { ErrorData } from '../../../../../packages/protocol/src/index.ts';
import { codedErrorParams } from '../coded-error';
import type { DesktopUndoErrorDetail } from '../contract-session';
import { coreFailure } from '../core-error';
import { worktreeErrorWithCode } from '../worktree-error';

/** A refused undo request keeps its closed cause as `detail`, which the page decides on; its `code` stays beside it. */
function undoRefusal(error: unknown): Error | undefined {
  const failure = (error as { detail?: { kind?: unknown; data?: ErrorData } } | null)?.detail;
  const data = failure?.kind === 'rpc' ? failure.data : undefined;
  if (data?.reason !== 'domainError') return undefined;
  const cause = data.detail;
  let detail: DesktopUndoErrorDetail;
  if (cause?.type === 'undoError') detail = { kind: 'undoError', reason: cause.reason };
  else if (cause?.type === 'undoIneligible') detail = { kind: 'undoIneligible', reason: cause.reason };
  else return undefined;
  return Object.assign(new Error(data.message ?? cause.reason), { code: data.code ?? cause.reason, detail });
}

export function coreErrorForWindow(error: unknown): unknown {
  const undo = undoRefusal(error);
  if (undo) return undo;
  // A refused argument names the sentence of the TypeError its handler throws: the core's `expected` is that text.
  const refused = (error as { detail?: { kind?: unknown; data?: { reason?: unknown; expected?: unknown } } } | null)
    ?.detail;
  if (
    refused?.kind === 'rpc' &&
    refused.data?.reason === 'invalidParams' &&
    typeof refused.data.expected === 'string' &&
    refused.data.expected
  ) {
    return new TypeError(refused.data.expected, { cause: error });
  }
  return coreFailure(error, (coded) => {
    const { code, details } = coded as Error & { code: string; details?: Record<string, unknown> };
    const shown = worktreeErrorWithCode(coded) as Error & { details?: unknown };
    const params = codedErrorParams(code, details ?? {});
    if (params) shown.details = params;
    else delete shown.details;
    return shown;
  });
}

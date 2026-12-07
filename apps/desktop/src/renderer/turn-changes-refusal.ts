// A turn's undo or reapply the runtime refused, as the change card says it: one line by the refusal's cause
// (`turnReviewRefused`, carried as the error's code), the runtime's own message behind details.
import type { DesktopTurnReviewErrorCode } from '../shared/contract';
import { type ScreenNotice, WordedError } from './ErrorNotice';
import { t } from './i18n';

/** What follows "Couldn’t undo ·" / "Couldn’t reapply ·". A cause a reader can do nothing with (a damaged or missing
 *  record, an internal state failure, a malformed request) has none: the line stays generic. */
const CAUSE: Partial<Record<DesktopTurnReviewErrorCode, string>> = {
  changedAfterTurn: 'a file changed after this turn',
  fileMissing: 'a file is missing',
  fileAlreadyExists: 'a file already exists',
  conflict: 'the changes conflict',
  notARepo: 'not a Git repository',
  rootUnavailable: 'the project folder is unavailable',
  turnRunning: 'the turn is still running',
  staleRevision: 'the card was out of date',
  alreadyInState: 'already done',
  notRevertable: 'this change can’t be reverted',
};

export function turnChangesRefusal(reason: unknown, reapply: boolean): ScreenNotice {
  if (reason instanceof WordedError) return reason.message;
  const head = reapply ? t('Couldn’t reapply') : t('Couldn’t undo');
  const code = (reason as { code?: unknown } | null)?.code;
  const cause = typeof code === 'string' && Object.hasOwn(CAUSE, code) ? CAUSE[code as DesktopTurnReviewErrorCode] : '';
  return { summary: cause ? `${head} · ${t(cause)}` : head, error: reason };
}

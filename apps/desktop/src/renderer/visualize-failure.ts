import { showNoticeToast } from './desktop-toasts';
import { fileDownloadFailureMessage, fileDownloadFailureNotice } from './file-download-transfer';
import { showVisualizeMissing } from './visualize-store';

/** The file of a failure the main process words "target not found", else ''. */
export const missingTarget = (reason: unknown): string =>
  /^target not found: (.+)$/.exec(fileDownloadFailureMessage(reason).replace(/^\w*Error:\s*/, ''))?.[1] ?? '';

/** A panel command a chat card asked for that failed: a gone file is said in
 *  the panel's body, anything else as the panel's own failures are. */
export function reportVisualizeFailure(sessionId: string, reason: unknown, failed: string): void {
  const file = missingTarget(reason);
  if (file) showVisualizeMissing(sessionId, file);
  else showNoticeToast(fileDownloadFailureNotice(reason, failed), { scope: 'visualize' });
}

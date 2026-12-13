import { ChevronRight, X } from 'lucide-react';
import { useState } from 'react';
import { showDesktopToast } from './desktop-toasts';
import { errorMessageText, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { HeightSeat } from './transcript-height-motion';
import { type TurnUndoSummary, turnUndoToastText } from './turn-changes-model';

/** One line under the card: an undo or reapply the runtime refused, in the reader's language, with the runtime's own
 *  text behind details; or why the card waits while a message undo runs. */
export function TurnChangesLine({ notice, onDismiss }: { notice: ScreenNotice; onDismiss(): void }) {
  const [open, setOpen] = useState(false);
  const { summary, failed, error } = screenNoticeProps(notice);
  const raw = error ? errorMessageText(error) : '';
  return (
    <HeightSeat motionKey={open}>
      <div className="turn-changes-line" data-tone="warn" role="alert">
        <div className="turn-changes-line-row">
          <span>{summary || failed || raw}</span>
          {raw && (summary || failed) && (
            <button
              type="button"
              className="turn-changes-line-more"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
            >
              <ChevronRight size={11} aria-hidden="true" data-open={open} />
              {t('More details')}
            </button>
          )}
          <button type="button" className="turn-changes-line-close" aria-label={t('Dismiss')} onClick={onDismiss}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>
        {open && raw && <p className="turn-changes-line-detail">{raw}</p>}
      </div>
    </HeightSeat>
  );
}

/** One line under the card after an undo or reapply: what it did, and behind a toggle the files it left alone and what
 *  undo never covers. */
export function TurnUndoResultLine({ summary, onDismiss }: { summary: TurnUndoSummary; onDismiss(): void }) {
  const [open, setOpen] = useState(false);
  const hasDetail = summary.leftAlone.length > 0 || Boolean(summary.snapshotFailed || summary.notCovered);
  return (
    <HeightSeat motionKey={open}>
      <div
        className="turn-changes-line turn-changes-result"
        data-tone={summary.tone === 'warn' ? 'warn' : undefined}
        role="status"
      >
        <div className="turn-changes-line-row">
          <span>{summary.text}</span>
          {hasDetail && (
            <button
              type="button"
              className="turn-changes-line-more"
              aria-expanded={open}
              onClick={() => setOpen(!open)}
            >
              <ChevronRight size={11} aria-hidden="true" data-open={open} />
              {summary.leftAlone.length > 0 ? t('Show files') : t('More details')}
            </button>
          )}
          <button type="button" className="turn-changes-line-close" aria-label={t('Dismiss')} onClick={onDismiss}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>
        {open && summary.snapshotFailed && <p className="turn-changes-result-scope">{summary.snapshotFailed}</p>}
        {open && summary.leftAlone.length > 0 && (
          <ul className="turn-changes-result-files">
            {summary.leftAlone.map((entry) => (
              <li key={entry.path}>
                <span className="turn-changes-result-path">{entry.path}</span>
                <span className="turn-changes-result-reason">{entry.reason}</span>
                {entry.detail && <span className="turn-changes-result-detail">{entry.detail}</span>}
              </li>
            ))}
          </ul>
        )}
        {open && summary.notCovered && <p className="turn-changes-result-scope">{summary.notCovered}</p>}
      </div>
    </HeightSeat>
  );
}

/** An undo or reapply's outcome as a toast, where no card shows its line. */
export function showTurnUndoToast(summary: TurnUndoSummary): void {
  showDesktopToast(turnUndoToastText(summary), summary.tone === 'warn' ? 'warn' : 'success');
}

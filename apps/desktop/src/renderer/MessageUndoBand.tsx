import { ChevronRight, LoaderCircle, X } from 'lucide-react';
import { type ReactNode, useContext, useId, useState } from 'react';
import type { DesktopPendingUndoPhase } from '../shared/contract';
import { t } from './i18n';
import {
  attentionOf,
  attentionText,
  dismissUndoOutcome,
  reapplyForcedFiles,
  receiptFailure,
  settleUndoOffer,
  type UndoAttention,
  undoCutOf,
  undoCutText,
  updateSessionUndo,
  useMessageUndo,
  useSessionUndo,
} from './message-undo';
import { SteerContext } from './steer-actions';
import './desktop/message-undo.css';

const PHASE_TITLE: Record<Exclude<DesktopPendingUndoPhase, 'needsAttention'>, string> = {
  stopping: 'Stopping work…',
  prepared: 'Undoing…',
  installing: 'Undoing…',
  abandoning: 'Restoring files…',
};

/** One band: one line, a "More details" toggle when it names more, and its actions. */
function UndoBandLine({
  tone,
  line,
  details = [],
  note,
  children,
}: {
  tone?: 'busy' | 'error';
  line: ReactNode;
  details?: readonly string[];
  note?: string;
  children?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const detailsId = useId();
  return (
    <div className="message-undo-band" data-tone={tone} role={tone === 'error' ? 'alert' : 'status'}>
      <div className="message-undo-band-row">
        {line}
        {details.length > 0 && (
          <button
            type="button"
            className="message-undo-band-more"
            aria-expanded={open}
            aria-controls={detailsId}
            onClick={() => setOpen((value) => !value)}
          >
            <ChevronRight size={12} aria-hidden="true" data-open={open} />
            {t('More details')}
          </button>
        )}
        {children}
      </div>
      {note && <p className="message-undo-band-note">{note}</p>}
      {open && details.length > 0 && (
        <ul className="message-undo-band-details" id={detailsId}>
          {details.map((entry) => (
            <li key={entry}>{entry}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

function closeButton(onClose: () => void) {
  return (
    <button type="button" className="message-undo-band-close" aria-label={t('Dismiss')} onClick={onClose}>
      <X size={14} aria-hidden="true" />
    </button>
  );
}

/** Above the composer: an undo in flight (the conversation is read-only meanwhile), one that needs attention, one that
 *  did not happen, or the prompt it handed back while a draft was there. What a committed undo did is said where it
 *  cut the conversation (MessageUndoMarker). */
export function MessageUndoBand() {
  const undo = useMessageUndo();
  const steer = useContext(SteerContext);
  const local = useSessionUndo(undo?.sessionId ?? '');
  if (!undo?.sessionId) return null;
  const { sessionId, pending } = undo;
  const outcome = pending?.receipt?.outcome;
  const attention: UndoAttention | undefined =
    (outcome && attentionOf(outcome)) ?? (pending?.phase === 'needsAttention' ? { paths: [], jobs: [] } : undefined);
  const acting = local.running === true || local.abandoning === true;
  // A cancel stops this device's own `thread/undo` too: its reply comes back `undoCancelled` and the cancel's tells.
  const cancel = (
    <button type="button" disabled={local.abandoning === true} onClick={undo.abandon}>
      {t('Cancel undo')}
    </button>
  );
  if (attention) {
    const { line, details } = attentionText(attention);
    return (
      <UndoBandLine
        tone="error"
        line={<span className="message-undo-band-text">{local.abandonError ?? local.failure?.line ?? line}</span>}
        details={details}
      >
        <button type="button" disabled={acting} onClick={undo.retry}>
          {t('Retry')}
        </button>
        {cancel}
      </UndoBandLine>
    );
  }
  if (undo.locked) {
    const phase = pending && pending.phase !== 'needsAttention' ? pending.phase : null;
    return (
      <UndoBandLine
        tone="busy"
        line={
          <>
            <LoaderCircle className="message-undo-band-spin" size={14} aria-hidden="true" />
            <span className="message-undo-band-text">
              {local.abandonError ?? t(phase ? PHASE_TITLE[phase] : 'Undoing…')}
              <small> · {t('Read-only')}</small>
            </span>
          </>
        }
      >
        {phase === 'stopping' && cancel}
      </UndoBandLine>
    );
  }
  const failure = local.failure ?? receiptFailure(pending);
  if (failure) {
    const close = local.failure
      ? () => updateSessionUndo(sessionId, { failure: undefined })
      : () => pending && dismissUndoOutcome(sessionId, pending.opId);
    const { reapplyOpId } = failure;
    return (
      <UndoBandLine
        tone={failure.tone === 'info' && !local.reapplyError ? undefined : 'error'}
        line={<span className="message-undo-band-text">{local.reapplyError ?? failure.line}</span>}
        details={failure.details}
        note={failure.note}
      >
        {reapplyOpId && (
          <button
            type="button"
            disabled={local.reapplying === true}
            onClick={() => void reapplyForcedFiles(sessionId, reapplyOpId)}
          >
            {t('Reapply')}
          </button>
        )}
        {(local.failure || failure.dismissible !== false) && closeButton(close)}
      </UndoBandLine>
    );
  }
  const { offer } = local;
  if (!offer) return null;
  return (
    <UndoBandLine line={<span className="message-undo-band-text">{t('Draft kept')}</span>}>
      <button
        type="button"
        onClick={() => {
          const record = offer.record;
          const restoreNotice = typeof record.notice === 'string' ? record.notice : undefined;
          if (steer?.draft.current?.restore(record, { notice: restoreNotice })) settleUndoOffer(sessionId, offer.opId);
        }}
      >
        {t('Load restored prompt')}
      </button>
      {closeButton(() => settleUndoOffer(sessionId, offer.opId))}
    </UndoBandLine>
  );
}

/** The line where a committed undo cut the conversation: what it removed. It stands while the thread's receipt
 *  names the cut (`undoCutOf`); the core clears that when the next turn starts. Not live: the virtualized transcript
 *  mounts it again on scroll, and the commit is announced once when it settles. */
export function MessageUndoMarker() {
  const pending = useMessageUndo()?.pending;
  const receipt = pending?.receipt;
  if (!receipt || !undoCutOf(pending)) return null;
  return (
    <div className="message-undo-marker">
      <span>{undoCutText(receipt)}</span>
    </div>
  );
}

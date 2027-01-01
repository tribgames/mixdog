import { CornerDownRight, X } from 'lucide-react';
import { useContext, useEffect, useState } from 'react';
import { deliveryUncertain, heldSendableNow, type PendingPromptItem } from './conversation-prompt-items';
import { t } from './i18n';
import { isPhoneSurfaceMarked } from './mobile-surface';
import { RoutineGlyph } from './routine-glyph';
import { SteerContext } from './steer-actions';
import { touchPrimaryPointer } from './surface-input-focus';
import './desktop/composer-queue.css';

/** The messages held for the running turn's end, riding on the prompt card in the order they run: one line for the
 *  next with how many follow it, or, expanded, every one with Edit, Send now and cancel. */
export function ComposerQueueTray({ items }: { items: PendingPromptItem[] }) {
  const steer = useContext(SteerContext);
  const [expanded, setExpanded] = useState(false);
  useEffect(() => {
    if (items.length < 2) setExpanded(false);
  }, [items.length]);
  // Touch has no hover or Ctrl: every action fills its row.
  const touch = touchPrimaryPointer() || isPhoneSurfaceMarked();
  const open = expanded && items.length > 1;
  const actions = steer?.actions;
  return (
    <section
      className="composer-queue"
      aria-label={t('Runs after this task')}
      data-expanded={open ? '' : undefined}
      {...(touch ? { 'data-touch': '' } : {})}
    >
      {(open ? items : items.slice(0, 1)).map((item, index) => {
        const id = String(item.id);
        // Not in the session queue yet (or a command the composer holds): nothing to send, edit or take back.
        const published = !item.steerLocal;
        const routine = item.routineTrigger;
        const body = routine ? (
          <span className="composer-queue-body">
            <RoutineGlyph kind={routine.kind} />
            {routine.name}
            {routine.event && <span className="composer-queue-event">{routine.event}</span>}
          </span>
        ) : (
          <span className="composer-queue-body">{item.text || t('Attached prompt')}</span>
        );
        return (
          <div key={id} className="composer-queue-row" data-queue-id={id}>
            <span className="composer-queue-n" aria-hidden="true">
              {open ? index + 1 : <CornerDownRight size={12} />}
            </span>
            {deliveryUncertain(item) ? (
              <span className="composer-queue-main">
                {body}
                <span className="composer-queue-note">{t('Delivery not confirmed. Not sent again.')}</span>
              </span>
            ) : (
              body
            )}
            {/* One toggle on the first row: "N more" opens the list, "Show less" closes it, keeping focus. */}
            {index === 0 && items.length > 1 && (
              <button
                type="button"
                className="composer-queue-action composer-queue-more"
                aria-expanded={open}
                onClick={() => setExpanded(!open)}
              >
                {open ? t('Show less') : t('{{n}} more', { n: items.length - 1 })}
              </button>
            )}
            {/* The collapsed row of several stands for the list ("N more"); a row that is the whole list edits. */}
            {(open || items.length === 1) && actions && published && !item.appAuthored && (
              <button type="button" className="composer-queue-action" onClick={() => actions.edit(id)}>
                {t('Edit')}
              </button>
            )}
            {actions && (
              <button
                type="button"
                className="composer-queue-action"
                disabled={!heldSendableNow(item)}
                onClick={() => actions.sendNow(id)}
              >
                {t('Send now')}
              </button>
            )}
            {actions && published && (
              <button
                type="button"
                className="composer-queue-action composer-queue-cancel"
                aria-label={t('Cancel message')}
                data-tooltip={t('Cancel message')}
                onClick={() => actions.cancel(id)}
              >
                <X size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        );
      })}
    </section>
  );
}

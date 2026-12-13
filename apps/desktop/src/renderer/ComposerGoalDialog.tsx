import { useEffect, useId, useRef, useState, type CSSProperties, type RefObject } from 'react';
import { containDialogTab, PaneDialogLayer } from './sidebar-dialog';
import { ErrorNotice, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { DialogCloseGlyphs } from './ui/primitives';
import type { GoalSnapshot } from './desktop-types';

type GoalEditorValue = { objective: string; timeLimitMinutes: number };

const MAX_TIME_LIMIT_MINUTES = 7 * 24 * 60;

export function ComposerGoalDialog({
  anchor,
  disabled,
  onStart,
  onSave,
  initialGoal,
  onClose,
  returnFocus,
}: {
  /** The composer control that opened the dialog; the card centers in its pane. */
  anchor: RefObject<HTMLElement | null>;
  disabled: boolean;
  onStart?(command: string): Promise<boolean>;
  onSave?(value: GoalEditorValue): Promise<boolean>;
  initialGoal?: GoalSnapshot;
  onClose(): void;
  returnFocus(): void;
}) {
  const titleId = useId();
  const [objective, setObjective] = useState(initialGoal?.objective || '');
  const [minutes, setMinutes] = useState(initialGoal ? String((initialGoal.timeLimitMs || 0) / 60_000) : '60');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const focusReturn = useRef(returnFocus);
  focusReturn.current = returnFocus;
  useEffect(() => () => focusReturn.current(), []);
  const close = () => {
    if (!busy) onClose();
  };
  return (
    <PaneDialogLayer anchor={anchor} onClose={close}>
      <section
        className="schedules-dialog composer-goal-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        style={{ '--mx-editor-width': '520px' } as CSSProperties}
        onKeyDown={containDialogTab}
      >
        <header>
          <h2 id={titleId}>{t(initialGoal ? 'Edit goal' : 'Set a goal')}</h2>
          <div className="schedules-dialog-header-actions">
            <button type="button" disabled={busy} aria-label={t('Close')} onClick={close}>
              <DialogCloseGlyphs />
            </button>
          </div>
        </header>
        <form
          onSubmit={async (event) => {
            event.preventDefault();
            // Portaled, yet inside the composer form's React tree: a bubbling
            // submit would also send the draft.
            event.stopPropagation();
            const duration = Number(minutes);
            if (
              !objective.trim() ||
              !Number.isInteger(duration) ||
              duration < 0 ||
              duration > MAX_TIME_LIMIT_MINUTES ||
              busy ||
              disabled
            )
              return;
            setBusy(true);
            setError('');
            try {
              const trimmedObjective = objective.trim();
              const timeFlag = duration ? ` --time ${duration}m` : '';
              const accepted = onSave
                ? await onSave({ objective: trimmedObjective, timeLimitMinutes: duration })
                : await onStart?.(`/goal ${trimmedObjective}${timeFlag}`);
              if (accepted) onClose();
              else setError(t('Goal could not be started. Your input has been kept.'));
            } catch (reason) {
              setError({ summary: t('Goal could not be started. Your input has been kept.'), error: reason });
            } finally {
              setBusy(false);
            }
          }}
        >
          <label className="schedules-field">
            <span>{t('Goal objective')}</span>
            <textarea
              // biome-ignore lint/a11y/noAutofocus: the goal dialog opens to type the objective, so focus goes to the field
              autoFocus
              required
              rows={4}
              maxLength={4000}
              value={objective}
              disabled={busy}
              onChange={(event) => setObjective(event.target.value)}
            />
          </label>
          <label className="schedules-field">
            <span>{t('Time limit in minutes')}</span>
            <input
              type="number"
              min="0"
              max={MAX_TIME_LIMIT_MINUTES}
              step="1"
              value={minutes}
              disabled={busy}
              onChange={(event) => setMinutes(event.target.value)}
            />
            <small>{t('Use 0 for no time limit. Paused time does not count.')}</small>
          </label>
          <footer>
            {error && <ErrorNotice {...screenNoticeProps(error)} />}
            <button type="button" className="secondary" disabled={busy} onClick={close}>
              {t('Cancel')}
            </button>
            <button type="submit" disabled={busy || disabled || !objective.trim()}>
              {t(initialGoal ? 'Save' : 'Start goal')}
            </button>
          </footer>
        </form>
      </section>
    </PaneDialogLayer>
  );
}

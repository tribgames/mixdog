import { t } from './i18n';

/** What a pane shows over a session whose transcript could not be read, with its retry. */
export function SessionUnavailableCover({ onRetry }: { onRetry(): void }) {
  return (
    <div className="pane-surface-cover session-unavailable" role="alert">
      <div className="session-unavailable-card">
        <strong>{t('Session unavailable')}</strong>
        <span>{t('The transcript could not be loaded.')}</span>
        <button type="button" className="mx-button" onClick={onRetry}>
          {t('Retry')}
        </button>
      </div>
    </div>
  );
}

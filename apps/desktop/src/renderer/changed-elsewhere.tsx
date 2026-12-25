import { t } from './i18n';
import './routines.css';

/** Another client changed or deleted what this editor holds; what was typed here stays.
 *  `onReload` drops it for the stored entry, and is left out when none is left to load. */
export function ChangedElsewhere({ busy = false, onReload }: { busy?: boolean; onReload?(): void }) {
  return (
    <p className="changed-elsewhere" role="alert">
      {t('Changed elsewhere')}
      {onReload && (
        <>
          {' · '}
          <button type="button" disabled={busy} onClick={onReload}>
            {t('Load again')}
          </button>
        </>
      )}
    </p>
  );
}

import { ProgressSpinner } from './ProgressSpinner';
import { t } from './i18n';

/** Host of an address, or '' when it has none (or is not an address). */
function browserHostLabel(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return '';
  }
}

/** The themed sheet covers the blank page at once; its spinner and host wait
 *  out the shared loader delay, so a page that paints quickly flashes neither. */
export function BrowserLoadingPlaceholder({ url }: { url: string }) {
  const host = browserHostLabel(url);
  return (
    <div className="browser-pane-loading" role="status" aria-label={t('Loading browser…')}>
      <ProgressSpinner size={24} className="mx-loading-delayed" aria-hidden="true" />
      {host && <span className="browser-pane-loading-host mx-loading-delayed">{host}</span>}
    </div>
  );
}

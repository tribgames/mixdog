import { BrowserLoadingPlaceholder } from './BrowserLoadingPlaceholder';
import type { BrowserPageFailure } from './browser-pane-page-state';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { emptyStateHost } from './empty-state-host';

/** What covers the page: the themed placeholder until a real page paints,
 *  the empty-address prompt, or a load failure with Retry. */
export function BrowserPageOverlays({
  painted,
  pageFailure,
  currentUrl,
  initialUrl,
  onRetry,
}: {
  painted: boolean;
  pageFailure: Pick<BrowserPageFailure, 'title' | 'detail'> | null;
  currentUrl: string;
  initialUrl?: string;
  onRetry(): void;
}) {
  return (
    <>
      {/* about:blank paints Chromium's default white; until a real page is
        committed the pane stays in the app theme instead. */}
      {!painted && !pageFailure && <BrowserLoadingPlaceholder url={currentUrl || initialUrl || ''} />}
      {painted && !currentUrl && (
        <div className="browser-pane-empty mx-empty-state mx-empty-state-cover" ref={emptyStateHost} aria-hidden="true">
          <span>{t('Search or enter address')}</span>
        </div>
      )}
      {pageFailure && (
        <div className="browser-pane-failure mx-empty-state mx-empty-state-cover" ref={emptyStateHost}>
          <ErrorNotice
            summary={pageFailure.title}
            recovery={typeof pageFailure.detail === 'string' ? pageFailure.detail : ''}
            error={typeof pageFailure.detail === 'string' ? undefined : pageFailure.detail.cause}
            role="status"
            onRetry={onRetry}
          />
        </div>
      )}
    </>
  );
}

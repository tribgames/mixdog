import type { ReactNode } from 'react';

import { emptyStateHost } from './empty-state-host';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { ProgressSpinner } from './ProgressSpinner';
import type { WebPageController, WebPageView } from './remote-web-page-state';
import { Button } from './ui/primitives';
import './remote-web-page.css';

/** One line over the page or the picture, in the place of the panel's own messages. */
function PageLine({ text, action, onDismiss }: { text: string; action?: ReactNode; onDismiss?(): void }) {
  return (
    <div className="browser-remote-status remote-web-page-line">
      <ErrorNotice summary={text} role="status" action={action} onDismiss={onDismiss} />
    </div>
  );
}

/** The picture is shown because the page could not open on this phone, or, with `refused`, may not open at all. */
export function WebPageNotice({ refused, onDismiss }: { refused: string; onDismiss(): void }) {
  const text = refused
    ? t('Could not open {{name}}', { name: refused.replace('http://', '') })
    : t("This page can't open on this phone. Opening it in the PC browser");
  return <PageLine text={text} onDismiss={onDismiss} />;
}

/** A page of the PC's localhost drawn by the phone, over the place of the picture. */
export function RemoteWebPage({
  view,
  controller,
  onPicture,
}: {
  view: WebPageView;
  controller: WebPageController;
  /** The person takes the PC's browser instead. */
  onPicture(): void;
}) {
  const { view: state, address, slow, outside, otherPort } = view;
  const host = address.replace('http://', '');
  const usable = state === 'shown' || state === 'lost';
  let line: ReactNode = null;
  if (state === 'lost') line = <PageLine text={t('Disconnected — reconnecting…')} />;
  else if (usable && outside) {
    line = (
      <PageLine
        text={outside}
        action={
          <button type="button" onClick={controller.openOutside}>
            {t('Open')}
          </button>
        }
        onDismiss={() => controller.dismiss('outside')}
      />
    );
  } else if (usable && otherPort) {
    line = (
      <PageLine
        text={t("This page also uses {{address}}, which this phone can't reach", { address: otherPort })}
        action={
          <button type="button" onClick={onPicture}>
            {t('View in PC browser')}
          </button>
        }
        onDismiss={() => controller.dismiss('otherPort')}
      />
    );
  }
  return (
    <div className="browser-pane-content remote-web-page" data-view={state}>
      <div ref={controller.mount} className="remote-web-page-slot" inert={!usable} />
      {state === 'starting' && (
        <div
          className="browser-pane-loading remote-web-page-loading mx-loading-delayed"
          role="status"
          aria-label={t('Loading browser…')}
        >
          <ProgressSpinner size={24} aria-hidden="true" />
          <span className="browser-pane-loading-host">{host}</span>
          {slow && (
            <>
              <span className="remote-web-page-slow">{t('Loading is taking longer than usual')}</span>
              <Button size="sm" onClick={onPicture}>
                {t('View in PC browser')}
              </Button>
            </>
          )}
        </div>
      )}
      {state === 'off' && (
        <div
          className="browser-pane-failure mx-empty-state mx-empty-state-cover error-notice-alone"
          ref={emptyStateHost}
        >
          <ErrorNotice
            error={`ERR_CONNECTION_REFUSED ${address}`}
            summary={t('Failed to load page')}
            recovery={t('Check that the server at {{address}} is running on your PC.', { address: host })}
            role="status"
            onRetry={controller.retry}
          />
        </div>
      )}
      {line}
    </div>
  );
}

import { showErrorToast } from './desktop-toasts';
import { t } from './i18n';
import { browserPageRequestsAvailable, requestBrowserPage } from './browser-page-request';
import { isSshConnectionWindow } from './desktop-connection';
import { linkOpenTarget } from './link-open-target';
import { isLoopbackWebUrl } from './remote-external-link';
import { isRemoteHostRenderer } from './remote-ui-projection';
import type { ScmContextMenuState } from './ScmContextMenu';
import { copyTextToClipboard, linkFileName } from './text-format';

export function reportOpenFailure(error: unknown) {
  showErrorToast(t('Unable to open file'), error);
}

/** Open a web page (a web URL or a served local page) where linkOpenTarget
 *  says: the session's browser pane, or the system browser. Rejects when the
 *  system browser cannot be opened. */
export async function openWebLink(
  sessionId: string | undefined,
  url: string,
  external?: boolean,
  newTab?: boolean
): Promise<void> {
  if (linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable(), external, url }) === 'pane') {
    requestBrowserPage(sessionId as string, url, newTab ? { newTab: true } : undefined);
    return;
  }
  const api = window.mixdogDesktop;
  if (api?.openExternal) {
    await api.openExternal(url);
    return;
  }
  // Only a surface without the desktop bridge opens a tab itself.
  window.open(url, '_blank', 'noopener');
}

/** Ctrl/Cmd-click and middle-click on a web link: the system browser. */
export function openWebLinkInSystemBrowser(sessionId: string | undefined, url: string): void {
  void openWebLink(sessionId, url, true).catch(reportOpenFailure);
}

/** A loopback page this device can show in the session's browser pane and in its own browser. An address on another machine
 *  (the PC of a paired device, a server) opens in the pane only; any other web page in the system browser only. */
export function webLinkOpensEitherWay(sessionId: string | undefined, url: string): boolean {
  return (
    isLoopbackWebUrl(url) &&
    !isRemoteHostRenderer() &&
    !isSshConnectionWindow() &&
    linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable(), url }) === 'pane'
  );
}

/** The press of a web link that has one place; Ctrl/Cmd (`other`) shows a remote page in the pane instead. */
export function pressWebLink(sessionId: string | undefined, url: string, other: boolean): void {
  if (other && isLoopbackWebUrl(url)) openWebLinkInSystemBrowser(sessionId, url);
  else void openWebLink(sessionId, url, other ? false : undefined).catch(reportOpenFailure);
}

/** The right-click menu of a web link, shared by chat links and page cards.
 *  The browser-pane entries exist only where linkOpenTarget picks the pane. */
export function webLinkMenu(
  sessionId: string | undefined,
  url: string,
  point: { x: number; y: number }
): ScmContextMenuState {
  const pane = linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable() }) === 'pane';
  const run = (action: Promise<unknown>) => void action.catch(reportOpenFailure);
  return {
    label: t('Open in'),
    heading: t('Open in'),
    ...point,
    items: [
      ...(pane
        ? [
            { id: 'open-mixdog-browser', label: t('Mixdog Browser'), onSelect: () => run(openWebLink(sessionId, url)) },
            {
              id: 'open-mixdog-browser-new-tab',
              label: t('Mixdog Browser (New Tab)'),
              onSelect: () => run(openWebLink(sessionId, url, false, true)),
            },
          ]
        : []),
      { id: 'open-system-browser', label: t('System Browser'), onSelect: () => run(openWebLink(sessionId, url, true)) },
      {
        id: 'copy-link',
        label: t('Copy link'),
        separatorBefore: true,
        onSelect: () => run(copyTextToClipboard(url)),
      },
      // A paired browser can only fetch same-origin/CORS URLs, which a chat
      // link almost never is: no dead entry there.
      ...(isRemoteHostRenderer()
        ? []
        : [
            {
              id: 'save-link-as',
              label: t('Save link as…'),
              onSelect: () =>
                run(
                  (async () => {
                    const save = window.mixdogDesktop?.saveFileAs;
                    if (!save) throw new Error(t('Desktop file access is unavailable.'));
                    await save(url, linkFileName(url));
                  })()
                ),
            },
          ]),
    ],
  };
}

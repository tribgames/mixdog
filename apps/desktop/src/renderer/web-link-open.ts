import { showErrorToast } from './desktop-toasts';
import { t } from './i18n';
import { browserPageRequestsAvailable, requestBrowserPage } from './browser-page-request';
import { isSshConnectionWindow } from './desktop-connection';
import { openAppItem, openingItems } from './link-open-app-menu';
import type { LinkOpenPlace } from './link-open-place-preference';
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

/** A loopback address on another machine: the PC of a paired device, a server. */
function isLoopbackElsewhere(url: string): boolean {
  return isLoopbackWebUrl(url) && (isRemoteHostRenderer() || isSshConnectionWindow());
}

/** A loopback page this device can show in the session's browser pane and in its own browser. An address on another machine
 *  opens in the pane only; any other web page in the system browser only. */
export function webLinkOpensEitherWay(sessionId: string | undefined, url: string): boolean {
  return (
    isLoopbackWebUrl(url) &&
    !isLoopbackElsewhere(url) &&
    linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable(), url }) === 'pane'
  );
}

/** The press of a web link that has one place; Ctrl/Cmd (`other`) shows a remote page in the pane instead. */
export function pressWebLink(sessionId: string | undefined, url: string, other: boolean): void {
  if (other && isLoopbackWebUrl(url)) openWebLinkInSystemBrowser(sessionId, url);
  else void openWebLink(sessionId, url, other ? false : undefined).catch(reportOpenFailure);
}

/** The right-click menu of a web link, shared by chat links and page cards; `label` names the link.
 *  The browser-pane entries exist only where linkOpenTarget picks the pane. */
export function webLinkMenu(
  sessionId: string | undefined,
  url: string,
  label: string,
  point: { x: number; y: number },
  /** Where a plain press goes when the address has one place; a chat link's by default. */
  pressed: LinkOpenPlace = linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable(), url }) === 'pane'
    ? 'inside'
    : 'default-app'
): ScmContextMenuState {
  const pane = linkOpenTarget({ sessionId, paneAvailable: browserPageRequestsAvailable() }) === 'pane';
  const run = (action: Promise<unknown>) => void action.catch(reportOpenFailure);
  const either = webLinkOpensEitherWay(sessionId, url);
  const openings = {
    inside: pane ? () => run(openWebLink(sessionId, url, false)) : undefined,
    defaultApp: pane && isLoopbackElsewhere(url) ? undefined : () => run(openWebLink(sessionId, url, true)),
    either,
  };
  const items = openingItems(openings, either ? undefined : pressed);
  if (pane) {
    items.splice(1, 0, {
      id: 'open-inside-new-tab',
      label: t('Open in new Mixdog tab'),
      onSelect: () => run(openWebLink(sessionId, url, false, true)),
    });
  }
  return {
    label,
    ...point,
    items: [
      ...items,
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
      ...(either ? [openAppItem()] : []),
    ],
  };
}

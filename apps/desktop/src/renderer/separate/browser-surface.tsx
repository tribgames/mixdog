import { useEffect, useRef, useState } from 'react';

import BrowserPane from '../BrowserPane.lazy';
import { requestBrowserImport, requestBrowserPage, revealBrowserPane } from '../browser-page-request';
import { type BrowserPart, standBrowserPart, takeBrowserPartBack } from '../browser-windows';
import { PANE_DOCK_CLOSE_EVENT } from '../pane-dock-chrome';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

/** The pages themselves go along in the main process (main/browser/part-views.ts), which gives this window its tabs. */
function Surface({ part: given, onClose }: SeparateSurfaceProps<BrowserPart>) {
  const [part] = useState(given);
  const { sessionId } = part;
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const onDockClose = (event: Event) => {
      if ((event as CustomEvent<{ surface: string }>).detail.surface === 'browser') close.current();
    };
    window.addEventListener(PANE_DOCK_CLOSE_EVENT, onDockClose);
    // Its last page is gone, or the agent put the browser away.
    const stop = window.mixdogDesktop?.onBrowserOpenRequested?.((request) => {
      if (request.sessionId === sessionId && request.hide) close.current();
    });
    return () => {
      window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onDockClose);
      stop?.();
    };
  }, [sessionId]);
  useEffect(
    () =>
      standBrowserPart(part, (ask) => {
        if (ask.type === 'page') requestBrowserPage(sessionId, ask.url, ask);
        else if (ask.type === 'import') requestBrowserImport(sessionId);
        else revealBrowserPane(sessionId);
      }),
    [part, sessionId]
  );
  return <BrowserPane sessionId={sessionId} active foreground focusAddressOnActivate={false} />;
}

export const browserSurface: SeparateSurface<BrowserPart> = {
  kind: 'browser',
  Surface,
  collect: () => ({}),
  restore: takeBrowserPartBack,
};

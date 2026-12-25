import { useEffect, useRef, useState } from 'react';

import { BrowserApprovalCard, BrowserApprovalHost, useBrowserApprovals } from '../BrowserApprovalHost';
import type { SeparateHandover } from '../../shared/separate-window';
import BrowserPane from '../BrowserPane.lazy';
import { standBrowserPanel } from '../browser-page-request';
import { type BrowserPart, takeBrowserPartBack } from '../browser-windows';
import { PANE_DOCK_CLOSE_EVENT } from '../pane-dock-chrome';
import { separateSelf } from './self';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

/** The step of the agent that waits for an answer, under its page: the chat it docks in stands in another window. */
export function WaitingApproval({ sessionId }: { sessionId: string }) {
  const [prompt, ...others] = useBrowserApprovals(sessionId);
  return (
    <>
      <BrowserApprovalHost />
      {prompt && (
        <div className="separate-approval">
          <BrowserApprovalCard
            key={prompt.id}
            prompt={prompt}
            queueLabel={others.length ? `1/${others.length + 1}` : undefined}
            hostSessionId={sessionId}
          />
        </div>
      )}
    </>
  );
}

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
  useEffect(() => standBrowserPanel(part), [part]);
  return (
    <>
      <BrowserPane sessionId={sessionId} active foreground focusAddressOnActivate={false} />
      <WaitingApproval sessionId={sessionId} />
    </>
  );
}

/** A window of tabs says which it has: pages opened there stand in it too. */
async function collect({ sessionId, tabIds }: BrowserPart): Promise<SeparateHandover> {
  if (!separateSelf() || !tabIds) return {};
  const page = await window.mixdogDesktop?.browserPageMetadata?.(sessionId);
  return page?.tabs ? { tabs: page.tabs.map(({ id }) => id) } : {};
}

async function end(part: BrowserPart, handover: SeparateHandover): Promise<void> {
  takeBrowserPartBack(part);
  const { tabs = part.tabIds ?? [] } = handover as { tabs?: string[] };
  const { browserPageMetadata, browserPageControl } = window.mixdogDesktop;
  for (const tabId of tabs) {
    const page = await browserPageMetadata?.(part.sessionId);
    if (page) await browserPageControl?.(part.sessionId, { type: 'close-tab', tabId, documentId: page.documentId });
  }
}

export const browserSurface: SeparateSurface<BrowserPart> = {
  kind: 'browser',
  Surface,
  collect,
  restore: takeBrowserPartBack,
  end,
};

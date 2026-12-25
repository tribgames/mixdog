import { type ReactNode, useEffect, useSyncExternalStore } from 'react';

import type { SeparatePanelKind } from '../../shared/separate-window';
import { bringPanel, panelReady, subscribeArrivedPanels } from './arrived-panels';

/** Its children once what the panel brought into this window is there for them; in any other window at once. */
export function ArrivedPanel({
  kind,
  sessionId,
  children,
}: {
  kind: SeparatePanelKind;
  sessionId: string;
  children: ReactNode;
}) {
  const ready = useSyncExternalStore(
    subscribeArrivedPanels,
    () => panelReady(kind),
    () => true
  );
  useEffect(() => {
    if (!ready) void bringPanel(kind, sessionId).catch(() => undefined);
  }, [kind, ready, sessionId]);
  return ready ? children : null;
}

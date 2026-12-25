import { createRoot } from 'react-dom/client';

import BrowserPane from '../BrowserPane.lazy';
import type { BrowserStand } from '../browser-windows';
import { browserSurface } from '../separate/browser-surface';
import '../styles.css';

/** The panel of the main window or of the conversation's own, or with a browser part in the address its window. */
const part = JSON.parse(decodeURIComponent(location.hash.slice(1)) || 'null') as BrowserStand | null;
const fixture = window as unknown as { partEnded: number };
fixture.partEnded = 0;
// The windows of the test are not shown; their pages draw as if they were.
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });

createRoot(document.getElementById('root') as HTMLElement).render(
  part?.kind === 'browser' ? (
    <browserSurface.Surface
      part={part}
      handover={{}}
      maximized={false}
      onToggleMaximize={() => undefined}
      onGoOn={async () => undefined}
      onClose={() => {
        fixture.partEnded += 1;
      }}
    />
  ) : (
    <BrowserPane sessionId="s" active foreground focusAddressOnActivate={false} />
  )
);

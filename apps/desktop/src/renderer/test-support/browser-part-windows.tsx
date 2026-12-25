import { createRoot } from 'react-dom/client';

import BrowserPane from '../BrowserPane.lazy';
import type { BrowserPart } from '../browser-windows';
import { browserSurface } from '../separate/browser-surface';
import '../styles.css';

/** The main window's panel, or with a part in the address the window of that part. */
const part = JSON.parse(decodeURIComponent(location.hash.slice(1)) || 'null') as BrowserPart | null;
const fixture = window as unknown as { partEnded: number };
fixture.partEnded = 0;
// The windows of the test are not shown; their pages draw as if they were.
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });

createRoot(document.getElementById('root') as HTMLElement).render(
  part ? (
    <browserSurface.Surface
      part={part}
      handover={{}}
      onClose={() => {
        fixture.partEnded += 1;
      }}
    />
  ) : (
    <BrowserPane sessionId="s" active foreground focusAddressOnActivate={false} />
  )
);

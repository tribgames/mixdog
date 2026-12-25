// Mobile emulation stays as it is: switching it turns on meta-viewport handling, and touch emulation flips pointer media queries.
import type { WebContents } from 'electron';

import type { DesktopBrowserViewportConfig, DesktopRemoteBrowserViewport } from '../../shared/contract';

type Size = { width: number; height: number };

interface BrowserRemoteDriveHost {
  /** Size and zoom the page window the way the pane surface does. */
  setGeometry(guest: WebContents, size: Size | undefined, zoom: number | undefined): void;
  /** What the pane that has the page last asked for. */
  paneGeometry(guest: WebContents): { size?: Size; zoom?: number };
  /** The pane's own viewport emulation path (a preset: every domain). */
  emulate(guest: WebContents, config: DesktopBrowserViewportConfig): Promise<void>;
  /** Lay the phone's device metrics over the page, touching no other
   *  emulation domain; `unfitMetrics` restores exactly the metrics before. */
  fitMetrics(guest: WebContents, viewport: DesktopRemoteBrowserViewport): Promise<void>;
  unfitMetrics(guest: WebContents): Promise<void>;
  /** The page's own size, which a page no pane ever sized gets back. */
  pageSize?(guest: WebContents): Size | undefined;
  /** Settles, and never rejects, when the screenshots of the page in flight ended; undefined while there is none. */
  capturing?(guest: WebContents): Promise<void> | undefined;
  /** A phone started or stopped driving any page of the session. */
  drivingChanged?(sessionId: string, driving: boolean): void;
}

interface Driven {
  sessionId: string;
  /** What the page is to be laid out as: the phone's viewport, or its own layout again (null). */
  wanted: DesktopRemoteBrowserViewport | null;
  /** The page's size and zoom before the fit, and the pane's zoom request then. */
  size: Size | undefined;
  zoom: number;
  paneZoom: number | undefined;
  /** The layout waits for a screenshot to end. */
  laying: Promise<void> | null;
}

export function createBrowserRemoteDrive(host: BrowserRemoteDriveHost) {
  /** A pane preset chosen while a phone drove the page: applied when it stops. */
  const heldPaneConfigs = new WeakMap<WebContents, DesktopBrowserViewportConfig>();
  /** Pages a phone drives, until their own layout is really sent. */
  const driven = new Map<WebContents, Driven>();
  const sessionDriven = (sessionId: string) => [...driven.values()].some((entry) => entry.sessionId === sessionId);

  /** Lay the page out as is wanted now. Resolves when it answers; a wish that a later one replaced, with that one. */
  function lay(guest: WebContents, entry: Driven): Promise<void> {
    // A screenshot puts back, when it ends, the size and metrics it began with: nothing is laid before.
    if (!entry.laying && !host.capturing?.(guest)) return layNow(guest, entry);
    entry.laying ??= (async () => {
      for (let shot = host.capturing?.(guest); shot; shot = host.capturing?.(guest)) await shot;
      entry.laying = null;
      await layNow(guest, entry);
    })();
    return entry.laying;
  }

  async function layNow(guest: WebContents, entry: Driven): Promise<void> {
    const { wanted, sessionId } = entry;
    if (wanted) {
      if (guest.isDestroyed()) return;
      host.setGeometry(guest, { width: wanted.width, height: wanted.height }, 1);
      await host.fitMetrics(guest, wanted);
      return;
    }
    driven.delete(guest);
    try {
      if (guest.isDestroyed()) return;
      const pane = host.paneGeometry(guest);
      const zoom = pane.zoom !== undefined && pane.zoom !== entry.paneZoom ? pane.zoom : entry.zoom;
      host.setGeometry(guest, pane.size ?? entry.size, zoom);
      await host.unfitMetrics(guest);
      const held = heldPaneConfigs.get(guest);
      // Driven again before the page answered: the preset waits on.
      if (!held || driven.has(guest)) return;
      heldPaneConfigs.delete(guest);
      await emulate(guest, held);
    } finally {
      if (!sessionDriven(sessionId)) host.drivingChanged?.(sessionId, false);
    }
  }

  async function emulate(guest: WebContents, config: DesktopBrowserViewportConfig): Promise<void> {
    try {
      await host.emulate(guest, config);
    } finally {
      // A preset is several commands, each sent when the page answered the last: one may have come over a fit begun meanwhile.
      const entry = driven.get(guest);
      if (entry?.wanted) await lay(guest, entry);
    }
  }

  return {
    driven: (guest: WebContents): boolean => driven.has(guest),
    /** The pane's preset: applied, or held back while a phone drives the page. */
    async configurePane(guest: WebContents, config: DesktopBrowserViewportConfig): Promise<void> {
      if (driven.has(guest)) {
        heldPaneConfigs.set(guest, config);
        return;
      }
      heldPaneConfigs.delete(guest);
      await emulate(guest, config);
    },
    async apply(sessionId: string, guest: WebContents, viewport: DesktopRemoteBrowserViewport): Promise<void> {
      if (guest.isDestroyed()) return;
      const announce = !sessionDriven(sessionId);
      let entry = driven.get(guest);
      if (!entry) {
        entry = {
          sessionId,
          wanted: viewport,
          size: host.pageSize?.(guest),
          zoom: guest.getZoomFactor(),
          paneZoom: host.paneGeometry(guest).zoom,
          laying: null,
        };
        driven.set(guest, entry);
      }
      entry.wanted = viewport;
      if (announce) host.drivingChanged?.(sessionId, true);
      await lay(guest, entry);
    },
    /** The phone stopped driving the page: the metrics and zoom before the
     *  fit come back, and the pane's size — still without a reload. A zoom or
     *  preset the pane chose meanwhile wins over the one before. */
    async restore(guest: WebContents): Promise<void> {
      const entry = driven.get(guest);
      if (!entry) return;
      entry.wanted = null;
      await lay(guest, entry);
    },
  };
}

export type BrowserRemoteDrive = ReturnType<typeof createBrowserRemoteDrive>;

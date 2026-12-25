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
  /** A phone started or stopped driving any page of the session. */
  drivingChanged?(sessionId: string, driving: boolean): void;
}

interface Driven {
  sessionId: string;
  /** The page's zoom before the fit, and the pane's zoom request then. */
  zoom: number;
  paneZoom: number | undefined;
}

export function createBrowserRemoteDrive(host: BrowserRemoteDriveHost) {
  /** A pane preset chosen while a phone drove the page: applied when it stops. */
  const heldPaneConfigs = new WeakMap<WebContents, DesktopBrowserViewportConfig>();
  /** Pages a phone drives. */
  const driven = new Map<WebContents, Driven>();
  const sessionDriven = (sessionId: string) => [...driven.values()].some((entry) => entry.sessionId === sessionId);

  return {
    driven: (guest: WebContents): boolean => driven.has(guest),
    /** The pane's preset: applied, or held back while a phone drives the page. */
    async configurePane(guest: WebContents, config: DesktopBrowserViewportConfig): Promise<void> {
      if (driven.has(guest)) heldPaneConfigs.set(guest, config);
      else await host.emulate(guest, config);
    },
    async apply(sessionId: string, guest: WebContents, viewport: DesktopRemoteBrowserViewport): Promise<void> {
      if (guest.isDestroyed()) return;
      const announce = !sessionDriven(sessionId);
      if (!driven.has(guest)) {
        driven.set(guest, { sessionId, zoom: guest.getZoomFactor(), paneZoom: host.paneGeometry(guest).zoom });
      }
      if (announce) host.drivingChanged?.(sessionId, true);
      host.setGeometry(guest, { width: viewport.width, height: viewport.height }, 1);
      await host.fitMetrics(guest, viewport);
    },
    /** The phone stopped driving the page: the metrics and zoom before the
     *  fit come back, and the pane's size — still without a reload. A zoom or
     *  preset the pane chose meanwhile wins over the one before. */
    async restore(guest: WebContents): Promise<void> {
      const entry = driven.get(guest);
      if (!entry) return;
      const { sessionId } = entry;
      driven.delete(guest);
      const held = heldPaneConfigs.get(guest);
      heldPaneConfigs.delete(guest);
      try {
        if (guest.isDestroyed()) return;
        const pane = host.paneGeometry(guest);
        host.setGeometry(guest, pane.size, pane.zoom !== entry.paneZoom ? pane.zoom : entry.zoom);
        await host.unfitMetrics(guest);
        if (!held) return;
        // Driven again before the page answered: the preset waits on, unless the pane chose another since.
        if (!driven.has(guest)) await host.emulate(guest, held);
        else if (!heldPaneConfigs.has(guest)) heldPaneConfigs.set(guest, held);
      } finally {
        if (!sessionDriven(sessionId)) host.drivingChanged?.(sessionId, false);
      }
    },
  };
}

export type BrowserRemoteDrive = ReturnType<typeof createBrowserRemoteDrive>;

import type { WebContents } from 'electron';
import type { DesktopBrowserTab } from '../../shared/contract';
import type { BrowserGuestCdp } from './cdp';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserUrlPolicy } from './url-policy';
import type { BrowserScreenshotCapture } from './screenshot';
import type { BrowserDisplayTexture } from './display-textures';
import type { createBrowserInputDispatch } from './input-dispatch';
import type { createBrowserLocalPrompts } from './local-prompts';
import type { BrowserPageLists } from './page-lists';
import type { BrowserLeaveConfirmation } from './leave-confirmation';
import { createPageSurfaceState, type Size } from './page-surface-state';
import { createPageSurfaceFrame } from './page-surface-frame';
import { createPageSurfaceControl, zoomGuest } from './page-surface-control';

/** A session id here names who shows its pages (part-views): the session's panel, or a part of it in a window of its
 *  own. */
export interface BrowserPageSurfaceHost {
  ensureGuest(sessionId: string, options: { reveal: false; user?: boolean }): Promise<WebContents>;
  state: BrowserGuestStateStore;
  cdp: BrowserGuestCdp;
  dispatchInput?: ReturnType<typeof createBrowserInputDispatch>;
  prompts?: ReturnType<typeof createBrowserLocalPrompts>;
  lists?: Pick<BrowserPageLists, 'describe' | 'choose' | 'used'>;
  urlPolicy: BrowserUrlPolicy;
  assertUrl(url: string, pageGenerated: boolean): Promise<void>;
  /** Size the page window's content area; returns the DIP size it actually
   *  took (fractional display scales cannot reach every DIP size), or null
   *  when the page has no window. */
  resize(guest: WebContents, width: number, height: number): Size | null;
  /** Window size and zoom in DIPs, plus the exact pixel size of the frames the
   *  window currently composites (see frame-pixels). */
  viewport(guest: WebContents): {
    width: number;
    height: number;
    zoom: number;
    pixels: Size;
  };
  capture(
    guest: WebContents,
    geometryKey: string,
    pixels: Size,
    signal?: AbortSignal
  ): Promise<BrowserScreenshotCapture>;
  captureTexture?(guest: WebContents, documentId: string, pixels: Size): BrowserDisplayTexture | undefined;
  /** The page's next GPU frame. */
  texturePainted?(guest: WebContents): Promise<void>;
  releaseCapture?(guest: WebContents): void;
  currentGuest?(sessionId: string): WebContents | null;
  /** False while another window has the page: this pane's size and zoom are remembered, not applied. */
  sizes?(sessionId: string, guest: WebContents): boolean;
  /** The user pressed or typed in this page, so it is theirs from now on. */
  userTouched?(sessionId: string, guest: WebContents): void;
  /** The page the session's agent last drove and the turn it did so in. */
  agentPage?(sessionId: string): { guest: WebContents; turn: number; paused: boolean } | null;
  /** Another page sharing this page's renderer (its opener or a popup) whose
   *  dialog blocks this page too; null when none does. */
  dialogOwner?(guest: WebContents): WebContents | null;
  /** Runs a person's request that may leave the page, so a beforeunload veto
   *  becomes a question instead of a silent no-op. */
  leave?: Pick<BrowserLeaveConfirmation, 'request'>;
  /** A streaming phone drives this page's viewport: pane resizes and zoom
   *  are remembered, not applied, until it stops. */
  remoteDriven?(guest: WebContents): boolean;
  tabs?: {
    list(sessionId: string): DesktopBrowserTab[];
    /** What the pane is given to show; `list` when absent. */
    shown?(sessionId: string): DesktopBrowserTab[];
    select(sessionId: string, tabId: string, follow?: 'agent' | 'resume'): void;
    create(sessionId: string, requestId?: string): void;
    close(sessionId: string, tabId: string): void;
  };
}

export function createBrowserPageSurface(host: BrowserPageSurfaceHost) {
  const state = createPageSurfaceState(host);
  const { viewportChanges, paneSizes, paneZooms, presentedGuests, invalidateGeometry, resizeGuest, bumpScale } = state;
  const frame = createPageSurfaceFrame(host, state);

  return {
    frame,
    metadata: frame.metadata,
    releasePixels(sessionId: string, guest: WebContents): void {
      if (presentedGuests.get(sessionId) === guest) presentedGuests.delete(sessionId);
      frame.releasePixels(guest);
    },
    control: createPageSurfaceControl(host, state),
    /** The size and zoom the session's pane last asked for, if any. */
    paneGeometry(sessionId: string): { size?: Size; zoom?: number } {
      return { size: paneSizes.get(sessionId), zoom: paneZooms.get(sessionId) };
    },
    /** Size and zoom a page for a phone driving it, or back for its pane. */
    setGeometry(guest: WebContents, size: Size | undefined, zoom: number | undefined): void {
      if (guest.isDestroyed()) return;
      if (size) {
        invalidateGeometry(guest);
        resizeGuest(guest, size, true);
      }
      if (zoom !== undefined) zoomGuest(host, state, guest, zoom);
    },
    /** The pages stand in this pane again, which may have the same page and size as before they left. */
    returned(sessionId: string, guests: readonly WebContents[]): void {
      presentedGuests.delete(sessionId);
      for (const guest of guests) {
        if (guest.isDestroyed() || host.remoteDriven?.(guest)) continue;
        const size = paneSizes.get(sessionId);
        const zoom = paneZooms.get(sessionId);
        if (size) {
          invalidateGeometry(guest);
          resizeGuest(guest, size);
        }
        if (zoom !== undefined) zoomGuest(host, state, guest, zoom);
      }
    },
    beginViewportChange(guest: WebContents): () => void {
      viewportChanges.set(guest, (viewportChanges.get(guest) ?? 0) + 1);
      invalidateGeometry(guest);
      return () => {
        const remaining = (viewportChanges.get(guest) ?? 1) - 1;
        if (remaining) viewportChanges.set(guest, remaining);
        else viewportChanges.delete(guest);
        invalidateGeometry(guest);
      };
    },
    release(sessionId: string) {
      const guest = presentedGuests.get(sessionId);
      if (guest) frame.releasePixels(guest);
      paneSizes.delete(sessionId);
      paneZooms.delete(sessionId);
      presentedGuests.delete(sessionId);
    },
    /** Offscreen pages read the display scale only on resize or navigation. */
    refreshScale(): void {
      bumpScale();
      for (const [sessionId, guest] of presentedGuests) {
        const size = paneSizes.get(sessionId);
        if (!size || guest.isDestroyed() || !guest.isOffscreen() || host.sizes?.(sessionId, guest) === false) continue;
        invalidateGeometry(guest);
        resizeGuest(guest, size);
      }
    },
  };
}

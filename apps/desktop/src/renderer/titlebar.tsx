// Window title bar: a clean drag band. The workspace tab strips moved into
// the panes themselves (WorkspaceTabStrip); the bar keeps the draggable run
// and the Windows caption reserve. The updater lives in the activity rail.
import { useLayoutEffect, useSyncExternalStore } from 'react';

import { t } from './i18n';
import { useMobileRemoteSurface } from './mobile-surface';
import { RemotePcSwitcher } from './RemotePcSwitcher';
import { isElectronRenderer } from './remote-ui-projection';

type WindowControlsOverlay = EventTarget & { readonly visible: boolean };

function windowControlsOverlay(): WindowControlsOverlay | undefined {
  if (typeof navigator === 'undefined') return undefined;
  return (navigator as { windowControlsOverlay?: WindowControlsOverlay }).windowControlsOverlay;
}

function subscribeWindowControlsOverlay(listener: () => void): () => void {
  const overlay = windowControlsOverlay();
  overlay?.addEventListener('geometrychange', listener);
  return () => overlay?.removeEventListener('geometrychange', listener);
}

const windowControlsOverlayVisible = (): boolean => windowControlsOverlay()?.visible === true;

function useWindowControlsOverlayVisible(): boolean {
  return useSyncExternalStore(subscribeWindowControlsOverlay, windowControlsOverlayVisible, () => false);
}

/** A plain browser tab (not Electron, not the phone layout, no native caption
 *  overlay) has nothing to drag and no caption to clear: it drops the title
 *  band and the activity rail carries the PC switcher at its top instead. */
export function usePlainBrowserChrome(): boolean {
  const phoneLayout = useMobileRemoteSurface();
  const captionOverlay = useWindowControlsOverlayVisible();
  return !isElectronRenderer() && !phoneLayout && !captionOverlay;
}

export function DesktopTitlebar() {
  const phoneLayout = useMobileRemoteSurface();
  const windowsCaptionControls = useWindowControlsOverlayVisible();
  const bandless = usePlainBrowserChrome();
  // Band-height consumers (floating side sheet, backdrop, dialogs) read
  // --titlebar-height; the root marker zeroes it while no band renders.
  useLayoutEffect(() => {
    if (!bandless) return undefined;
    const root = document.documentElement;
    root.setAttribute('data-mixdog-titlebar', 'hidden');
    return () => root.removeAttribute('data-mixdog-titlebar');
  }, [bandless]);
  if (bandless) return null;
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the top-level header is the window's banner landmark, which takes a name.
    <header className="topbar" aria-label={t('Window bar')}>
      {/* The leading edge holds the PC menu: a remote surface names the PC it
          drives ("● PC ▾"); the main window shows nothing until
          PCs are saved, then "● this PC ▾". The phone has no title row; its
          brand button and drawer carry the same information. */}
      {!phoneLayout && <RemotePcSwitcher />}
      <div className="titlebar-spacer" aria-hidden="true" />
      {windowsCaptionControls && <div className="titlebar-caption-space" aria-hidden="true" />}
    </header>
  );
}

// The tray icon is the way back to a window hidden by close-to-background on
// Windows and Linux, and its menu carries an explicit Quit. It exists from
// launch, whatever the close setting.
import { Menu, nativeImage, Tray } from 'electron';

import { nativeT } from './native-i18n';

export interface DesktopTrayOptions {
  /** mixdog.ico on Windows (multi-size; the shell picks per DPI), tray.png on Linux (Electron reads its @2x beside it). */
  iconPath: string;
  open(): void;
  /** Load the window's interface again: the way out of a window that shows nothing while the app runs. */
  reload(): void;
  /** The ordinary quit path. */
  quit(): void;
}

export interface DesktopTray {
  /** Rebuild the tooltip and menu in the current UI language. */
  relabel(): void;
  dispose(): void;
}

export function createDesktopTray(options: DesktopTrayOptions): DesktopTray {
  const tray = new Tray(nativeImage.createFromPath(options.iconPath));
  tray.on('click', () => options.open());
  const relabel = () => {
    tray.setToolTip('Mixdog');
    tray.setContextMenu(
      Menu.buildFromTemplate([
        { label: nativeT('Open Mixdog'), click: () => options.open() },
        { label: nativeT('Reload interface'), click: () => options.reload() },
        { type: 'separator' },
        { label: nativeT('Quit Mixdog'), click: () => options.quit() },
      ])
    );
  };
  relabel();
  return {
    relabel,
    dispose() {
      if (!tray.isDestroyed()) tray.destroy();
    },
  };
}

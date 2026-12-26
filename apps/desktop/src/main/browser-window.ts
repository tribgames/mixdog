import { BrowserWindow as ElectronWindow } from 'electron';

import { heldWindows } from './held-windows';

// Start checks (app-start.electron.test.mjs) run the whole app with its windows held off every display: the boot, the
// renderer handshake and the core connection happen as usual, only the show step is skipped.
export const windowsHeldHidden = process.env.MIXDOG_DESKTOP_HIDDEN_WINDOW === '1';

/** What every window of the app is made with. */
export const BrowserWindow = windowsHeldHidden ? heldWindows(ElectronWindow) : ElectronWindow;
export type BrowserWindow = ElectronWindow;

import * as electron from 'electron';
import { BrowserWindow as ElectronWindow } from 'electron';

import { heldWindows } from './held-windows';

/** `1`: a start check (app-start.electron.test.mjs) runs the whole app with its windows never shown; the boot, the renderer
 *  handshake and the core connection happen as usual. `desktop`: the launcher (scripts/dev-isolated-supervisor.mjs) runs the
 *  app on a Windows desktop no display has, where its windows are shown, and so paint, as they do anywhere. An installed
 *  app started from a shell of such a run inherits the variable and takes no notice of it. */
const development = (electron as { app?: Electron.App }).app?.isPackaged === false;
const hiddenRun = development ? process.env.MIXDOG_DESKTOP_HIDDEN_WINDOW : undefined;
export const windowsHeldHidden = hiddenRun === '1';
/** Nobody watches this run: what the system itself shows or plays for an app (unseen-run.ts) stays off, too. */
export const runsUnseen = windowsHeldHidden || hiddenRun === 'desktop';

/** What every window of the app is made with. */
export const BrowserWindow = windowsHeldHidden ? heldWindows(ElectronWindow) : ElectronWindow;
export type BrowserWindow = ElectronWindow;

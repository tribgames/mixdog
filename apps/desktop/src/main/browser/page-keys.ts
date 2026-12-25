import type { WebContents } from 'electron';

import { appMayTakeKey, type BrowserPageKey } from '../../shared/browser-page-key';
import { agentInputInFlight } from './agent-input';

/** Gives the app the shortcuts pressed while a page shown natively has the keyboard: the window's own page never hears of
 *  them. Those the app leaves come back to the page as input of the pane's. */
export function watchPageKeys(guest: WebContents, tell: (key: BrowserPageKey) => void): void {
  /** One was given to the app, which may wait for the end of the chord (the tab switcher). */
  let chord = false;
  guest.on('before-input-event', (event, input) => {
    if (agentInputInFlight(guest)) return;
    const key = {
      webContentsId: guest.id,
      key: input.key,
      code: input.code,
      ctrlKey: input.control,
      altKey: input.alt,
      shiftKey: input.shift,
      metaKey: input.meta,
      repeat: input.isAutoRepeat,
    };
    if (input.type === 'keyUp') {
      if (!chord || (input.key !== 'Control' && input.key !== 'Meta')) return;
      chord = false;
      tell({ ...key, type: 'keyup' });
      return;
    }
    if (input.type !== 'keyDown' || input.isComposing || !appMayTakeKey(key)) return;
    event.preventDefault();
    chord = true;
    tell({ ...key, type: 'keydown' });
  });
}

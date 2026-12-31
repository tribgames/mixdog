import type { Input, WebContents } from 'electron';

import type { BrowserPageKey } from '../../shared/browser-page-key';
import { agentInputInFlight } from './agent-input';

/** Shortcuts of the app (renderer/app-workspace-shortcuts.ts) that a page does not get. The rest of the app's are chords
 *  that pages have a use for, and stay with the page. */
const APP = new Set([...'nw123456789p,', 'tab', 'pageup', 'pagedown']);
const APP_SHIFTED = new Set(['tab', 'p', 'f']);

type Taken = Pick<BrowserPageKey, 'pane' | 'opens'>;

/** Who gets the key instead of the page; null: the page. */
export function takenFromPage({ key: name, control, alt, shift, meta }: Input, appKeys: boolean): Taken | null {
  const key = name.toLowerCase();
  const command = control || meta;
  // Windows sends AltGr as Ctrl and Alt together: it types a character, in some layout or other.
  if (command && alt) return null;
  if (alt) return !shift && (key === 'arrowleft' || key === 'arrowright') ? { pane: true, opens: false } : null;
  if (key === 'f5') return { pane: true, opens: false };
  if (!command) return null;
  if (key === '=' || key === '+') return { pane: true, opens: false };
  if (!shift && (key === 'r' || key === '-' || key === '0')) return { pane: true, opens: false };
  if (!shift && key === 'l') return { pane: true, opens: true };
  if (!appKeys) return null;
  if ((shift ? APP_SHIFTED : APP).has(key)) return { pane: false, opens: true };
  // The side bar and the bottom panel open beside the page, which is typed in on.
  return key === (shift ? 'b' : 'j') ? { pane: false, opens: false } : null;
}

export function watchPageKeys(
  guest: WebContents,
  host: {
    /** Whether the window that shows the page answers the app's shortcuts. */
    appKeys(): boolean;
    /** Gives the window's own page the keyboard. */
    focusWindow(): void;
    tell(key: BrowserPageKey): void;
  }
): void {
  guest.on('before-input-event', (event, input) => {
    const sent = agentInputInFlight(guest);
    // A key the page leaves goes on to the app's menu, whose Undo or Select All is for whatever the person types in.
    guest.setIgnoreMenuShortcuts(sent);
    if (input.type !== 'keyDown' || input.isComposing || sent) return;
    const taken = takenFromPage(input, host.appKeys());
    if (!taken) return;
    event.preventDefault();
    // Before anything opens, for the next key to go there.
    if (taken.opens) host.focusWindow();
    host.tell({
      ...taken,
      webContentsId: guest.id,
      key: input.key,
      code: input.code,
      ctrlKey: input.control,
      altKey: input.alt,
      shiftKey: input.shift,
      metaKey: input.meta,
      repeat: input.isAutoRepeat,
    });
  });
}

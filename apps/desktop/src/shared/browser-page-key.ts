/** A key pressed in a page shown natively that the app or its browser pane takes, as it does over the page's picture. */
export interface BrowserPageKey {
  webContentsId: number;
  type: 'keydown' | 'keyup';
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
  repeat: boolean;
}

/** Those of the app (renderer/app-workspace-shortcuts.ts) and of the browser pane (renderer/use-browser-page-input.ts). */
const PLAIN = new Set([...'nwq123456789pk/fbj,o=+-0rl', 'tab', 'pageup', 'pagedown', 'arrowup', 'arrowdown']);
const SHIFTED = new Set([...'pfb=+-0', 'tab']);

/** Whether the app may take the key. One it then leaves goes to the page. */
export function appMayTakeKey({
  key: name,
  code,
  ctrlKey,
  altKey,
  shiftKey,
  metaKey,
}: Omit<BrowserPageKey, 'webContentsId' | 'type' | 'repeat'>): boolean {
  const key = name.toLowerCase();
  if (key === 'f5') return true;
  if (!ctrlKey && !metaKey) return altKey && !shiftKey && (key === 'arrowleft' || key === 'arrowright');
  if (altKey) return !shiftKey && (key === 'n' || code === 'KeyN');
  return shiftKey ? SHIFTED.has(key) || code === 'BracketLeft' || code === 'BracketRight' : PLAIN.has(key);
}

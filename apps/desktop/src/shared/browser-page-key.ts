/** A shortcut pressed in a page shown natively, which the main process took for good (main/browser/page-keys.ts). */
export interface BrowserPageKey {
  webContentsId: number;
  /** `pane`: the browser pane's own (reload, zoom, address, back and forward), else one of the app. */
  pane: boolean;
  /** It opens or shows something to type in: the window has the keyboard already, not the page. */
  opens: boolean;
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
  repeat: boolean;
}

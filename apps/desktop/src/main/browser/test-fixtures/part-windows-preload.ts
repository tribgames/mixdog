import { contextBridge, ipcRenderer } from 'electron';
import { DESKTOP_IPC } from '../../../shared/contract';
import { createBrowserTextureBridge } from '../../../preload/browser-texture';

const call =
  (channel: string) =>
  (...args: unknown[]) =>
    ipcRenderer.invoke(channel, ...args);

const heard = (channel: string) => (listener: (value: unknown) => void) => {
  const receive = (_event: unknown, value: unknown) => listener(value);
  ipcRenderer.on(channel, receive);
  return () => ipcRenderer.removeListener(channel, receive);
};

contextBridge.exposeInMainWorld('mixdogDesktop', {
  ...createBrowserTextureBridge(),
  browserPageControl: call(DESKTOP_IPC.browserPageControl),
  browserPageMetadata: call(DESKTOP_IPC.browserPageMetadata),
  browserPresentNative: call(DESKTOP_IPC.browserPresentNative),
  browserLeaveFullscreen: call(DESKTOP_IPC.browserLeaveFullscreen),
  browserSetActiveGuest: call(DESKTOP_IPC.browserSetActiveGuest),
  browserPanelShown: call(DESKTOP_IPC.browserPanelShown),
  browserConfigureGuestViewport: call(DESKTOP_IPC.browserConfigureGuestViewport),
  onBrowserOpenRequested: heard(DESKTOP_IPC.browserOpenRequested),
  onBrowserPageDrag: heard(DESKTOP_IPC.browserPageDrag),
  onBrowserPageKey: heard(DESKTOP_IPC.browserPageKey),
  onBrowserFullscreenChanged: heard(DESKTOP_IPC.browserFullscreenChanged),
});

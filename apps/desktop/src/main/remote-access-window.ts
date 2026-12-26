import type { DesktopRemoteAccessInfo } from '../shared/contract';
import { BrowserWindow } from './browser-window';

export async function showRemoteAccessWindow(
  info: DesktopRemoteAccessInfo,
  parent?: BrowserWindow | null
): Promise<void> {
  const browserQr = info.relayAppQrSvg;
  const paired = Boolean(browserQr);
  const body = paired
    ? `<div class="grid single">
  <div class="card"><b>Scan with your phone camera to install the Mixdog app</b>${browserQr}<small>Then open the app, tap Connect with a code, and enter the 6-digit code shown in Settings → Connection.<br/>Every new device asks this PC for approval.</small></div>
</div>`
    : `<div class="grid single">
  <div class="card"><b>Connecting…</b><small>Establishing the secure relay link. Close this window and press Ctrl+Shift+R again in a moment. If this persists, check this PC's internet connection.</small></div>
</div>`;
  const html = `<!doctype html><meta charset="utf-8"><title>Remote access</title>
<style>
  body { margin: 0; padding: 28px; background: #111114; color: #e9e9e9;
    font: 400 14px/21px system-ui, sans-serif; user-select: text; }
  h1 { margin: 0 0 4px; font-size: 17px; }
  p { margin: 0 0 18px; color: #a8a8a8; font-size: 12.5px; line-height: 18px; }
  .grid { display: flex; gap: 20px; }
  .grid.single { justify-content: center; }
  .grid.single .card { max-width: 244px; }
  .card { flex: 1; display: grid; gap: 10px; justify-items: center;
    padding: 16px 12px; border-radius: 12px; background: #222225; }
  .card b { font-size: 13px; }
  .card svg { width: 200px; height: 200px; border-radius: 8px; }
  .card small { color: #a8a8a8; font-size: 11px; text-align: center; }
</style>
<h1>Connect a device</h1>
<p>Works on any network. Approve the connection request that appears here.</p>
${body}`;
  const window = new BrowserWindow({
    width: 560,
    height: 560,
    resizable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    autoHideMenuBar: true,
    title: 'Remote access',
    backgroundColor: '#111114',
    parent: parent ?? undefined,
    webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  window.setMenuBarVisibility(false);
  await window.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
}

// Whether the "Connect a device" dialog is open, in this window or in another one of the app (Settings have their own): its
// requests are answered there then, and no window shows the notice.
import { isElectronRenderer } from './remote-ui-projection';

type RemoteClaimPromptListener = (active: boolean) => void;
type DialogNote = { open: boolean; ask?: true };

const dialog = { here: false, elsewhere: false };
const listeners = new Set<RemoteClaimPromptListener>();
let channel: BroadcastChannel | null = null;

export function isRemoteClaimPromptActive(): boolean {
  return dialog.here || dialog.elsewhere;
}

function setDialog(where: keyof typeof dialog, open: boolean): void {
  const before = isRemoteClaimPromptActive();
  dialog[where] = open;
  const active = isRemoteClaimPromptActive();
  if (active === before) return;
  for (const listener of [...listeners]) listener(active);
}

function connected(): BroadcastChannel | null {
  if (channel || typeof window === 'undefined' || !window.BroadcastChannel || !isElectronRenderer()) return channel;
  channel = new window.BroadcastChannel('mixdog:connect-dialog');
  channel.onmessage = ({ data }: MessageEvent<DialogNote>) => {
    setDialog('elsewhere', data.open);
    if (data.ask) channel?.postMessage({ open: dialog.here } satisfies DialogNote);
  };
  // A window that is closed is gone before its page can say so.
  const separate = window.mixdogDesktop?.separate;
  if (separate && !separate.self)
    separate.on((event) => {
      if (event.type === 'closed' && event.part.kind === 'settings') setDialog('elsewhere', false);
    });
  // A page that loaded again has no dialog any more, and learns of one that is open in another window.
  channel.postMessage({ open: dialog.here, ask: true } satisfies DialogNote);
  return channel;
}

export function setRemoteClaimPromptActive(next: boolean): void {
  if (dialog.here === next) return;
  const others = connected();
  setDialog('here', next);
  others?.postMessage({ open: next } satisfies DialogNote);
}

export function subscribeRemoteClaimPromptActive(listener: RemoteClaimPromptListener): () => void {
  connected();
  listeners.add(listener);
  return () => listeners.delete(listener);
}

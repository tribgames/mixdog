// What the Mixdog phone app (the Capacitor shell in apps/mobile) tells the relay
// web app it runs in — the counterpart of shared/remote-window.ts. The shell
// injects the host object on every page it loads (a WKUserScript on iOS, a
// JavaScript interface on Android), and also tags the user agent so the
// surface is recognised before any script runs. It is a label plus a small
// push bridge; it grants the page nothing beyond this app's own push token
// and the save sink for files the page downloaded (shared/native-file-save.ts).

import {
  NATIVE_FILE_SAVE_INTERACTIVE_CALLS,
  NATIVE_FILE_SAVE_INTERACTIVE_TIMEOUT_MS,
  type NativeFileSaveCalls,
} from './native-file-save';

export const NATIVE_APP_USER_AGENT_TOKEN = 'MixdogApp/';
export const NATIVE_PUSH_EVENT = 'mixdognativepush';
/** Fired on `window` by the shell when the app moves to the background or the screen locks. */
export const NATIVE_BACKGROUND_EVENT = 'mixdognativebackground';
/** Fired on `window` by the shell when the app returns to the foreground after a background stop. */
export const NATIVE_FOREGROUND_EVENT = 'mixdognativeforeground';
/** Fired on `window` by the shell when the active network changes while the app is on screen. */
export const NATIVE_NETWORK_CHANGE_EVENT = 'mixdognativenetwork';
/** Fired on `window` by the Android shell while a dictation take records (`NativeDictationEvent` detail). */
export const NATIVE_DICTATION_EVENT = 'mixdognativedictation';

/** Fired on `window` by the Android shell for an image, sound or video the user handed the page from outside it: the one
 *  the keyboard offers from the clipboard, a drop, or the clipboard's on `pasteClipboardImage` (`NativeImageEvent`
 *  detail). */
export const NATIVE_IMAGE_EVENT = 'mixdognativeimage';

/** One file: its bytes in base64, its MIME type and a name for it. */
export interface NativeImageEvent {
  name: string;
  type: string;
  data: string;
}

/** `level`: a block of audio was captured (RMS of samples in [-1, 1]); the first one means audio flows.
 *  `ended`: the take ended on its own (the mic failed, a call or another app took the audio, the app left the screen);
 *  `stopDictation` then answers what was said until then. */
export interface NativeDictationEvent {
  take: number;
  type: 'level' | 'ended';
  level?: number;
}

export type NativeAppPlatform = 'ios' | 'android';

export interface NativePushState {
  platform: 'apns' | 'fcm';
  /** '' until the OS has issued a token. */
  token: string;
  /** iOS development/debug builds use the APNs sandbox; omitted elsewhere. */
  sandbox?: boolean;
  /** Uncompressed P-256 public key, base64url; '' until generated. */
  publicKey: string;
  permission: 'granted' | 'denied' | 'prompt';
}

export interface NativeNotificationAction {
  action: 'open' | 'allow' | 'deny';
  sessionId: string;
  approvalId?: string;
  /** Parked-action id (peek/ack); absent from older shells. */
  id?: string;
  /** Host (relay device id) the push came from; absent = any host may act. */
  hostId?: string;
}

/** Fired on `window` by the shell on every app-update state change. */
export const NATIVE_UPDATE_EVENT = 'mixdognativeupdate';

export interface NativeAppUpdateState {
  status:
    | 'idle'
    | 'checking'
    | 'up-to-date'
    | 'available'
    | 'downloading'
    | 'ready'
    | 'needs-permission'
    | 'installing'
    | 'failed';
  /** Installed app version. */
  installed: string;
  /** Newest version, when one is known. */
  version?: string;
  receivedBytes?: number;
  totalBytes?: number;
  /** The user postponed this version. */
  dismissed?: boolean;
  error?: 'network' | 'verify' | 'storage' | 'install';
  /** The shell downloads updates on its own (no user Update tap). */
  auto?: boolean;
  /** The last release lookup failed; absent from older shells. */
  lastCheckError?: 'network';
  /** When the last release lookup ran (ms since epoch); absent from older shells. */
  lastCheckAt?: number;
}

/** Wall-clock ms, each answered once: absent when taken already. */
export interface NativeLaunchTimes {
  processStartedAt?: number;
  /** When the bundled PC picker last opened a page. */
  pickerLeftAt?: number;
}

export interface MixdogNativeCalls extends NativeFileSaveCalls {
  /** Android only. Older shells answer `null` (or never answer): no update feature. */
  getAppUpdate: [{ check?: boolean }, NativeAppUpdateState | null];
  startAppUpdate: [undefined, NativeAppUpdateState | null];
  cancelAppUpdate: [undefined, NativeAppUpdateState | null];
  installAppUpdate: [undefined, NativeAppUpdateState | null];
  dismissAppUpdate: [{ version: string }, NativeAppUpdateState | null];
  openAppUpdateInBrowser: [undefined, boolean];
  getPushState: [undefined, NativePushState];
  requestPush: [undefined, NativePushState];
  /** Opens this app's notification settings in the system (Android: app
   *  notification settings, else app details; iOS 16+: notification settings,
   *  else the app's settings). False when the system could not open them;
   *  older shells answer `null`. The shell fires `mixdognativepush` when the
   *  app returns to the foreground. */
  openNotificationSettings: [undefined, boolean | null];
  /** Opens an http(s) page in the system browser with no user gesture needed (capability `openExternal`).
   *  False when the shell refused the address or nothing could open it; older shells answer `null`. */
  openExternalUrl: [{ url: string }, boolean | null];
  /** The approval notification actions' words, in the web app's language
   *  (the card's 거부 / 이번만 허용); older shells answer `null`. */
  setNotificationLabels: [{ deny: string; allowOnce: string }, boolean | null];
  takePendingAction: [undefined, NativeNotificationAction | null];
  /** Actions this host may act on; they stay parked until acknowledged. */
  peekPendingActions: [{ hostId: string }, NativeNotificationAction[]];
  ackPendingAction: [{ id: string }, boolean];
  openHostPicker: [undefined, boolean];
  /** Bundled pairing screen only: it opens a PC's page now. */
  pickerLeft: [undefined, boolean | null];
  /** Bundled pairing screen only: the PC a launch opens by itself, '' for one the user chose. Kept until that PC connects,
   *  so a launch after one that never did shows the PC list. */
  setPendingLaunch: [{ hostId: string }, boolean | null];
  getPendingLaunch: [undefined, string | null];
  /** This page's PC connected; older shells answer `null`. */
  pcConnected: [{ hostId: string }, boolean | null];
  /** Older shells answer `null`. */
  takeLaunchTimes: [undefined, NativeLaunchTimes | null];
  /** Android only: capture starts now; false without the mic permission or a mic, `null` from older shells. */
  startDictation: [{ take: number }, boolean | null];
  /** The take's audio, or `null` when it captured none. */
  stopDictation: [{ take: number }, { data: string; mimeType: string } | null];
  cancelDictation: [{ take: number }, boolean | null];
  /** Android only: whether the clipboard holds an image; `null` from older shells. Nothing is pasted. */
  hasClipboardImage: [undefined, boolean | null];
  /** Android only: the clipboard's images arrive as `mixdognativeimage` events; false when it holds none. */
  pasteClipboardImage: [undefined, boolean | null];
  /** Bundled pairing screen only: the relay origins the WebView may load, the saved PCs' device ids (a notification from any
   *  other PC is not shown; on iOS, not its text), and the saved PCs' links, whose origin alone may use the PC's stored-view key. */
  setAllowedOrigins: [{ origins: string[]; hostIds: string[]; pcs: string[] }, boolean];
  /** The key of a PC saved with this page's own origin, for the view this phone stores of it (remote-stored-view-vault.ts): 32
   *  random bytes in base64, made on the first call and kept by the system's key store. It goes when the PC leaves the saved list.
   *  `null` for a PC not saved with this origin, without a usable key store, and from older shells: nothing is stored then. */
  getStoredViewKey: [{ hostId: string }, string | null];
  /** False for a PC not saved with this page's own origin. */
  dropStoredViewKey: [{ hostId: string }, boolean | null];
}

export interface MixdogNativeInfo {
  platform: NativeAppPlatform;
  version: string;
  /** Absent when only the user-agent tag was seen (no bridge). The native side
   *  answers only the bundled screen and paired relay origins. */
  call?<M extends keyof MixdogNativeCalls>(
    method: M,
    ...args: MixdogNativeCalls[M][0] extends undefined ? [] : [MixdogNativeCalls[M][0]]
  ): Promise<MixdogNativeCalls[M][1]>;
}

/** Android's `addWebMessageListener` object: origin-restricted, message based. */
interface AndroidMessageHost {
  postMessage(message: string): void;
  onmessage: ((event: { data: unknown }) => void) | null;
}

const ANDROID_CALL_TIMEOUT_MS = 10_000;
const androidWrappers = new WeakMap<object, MixdogNativeInfo>();

function androidInfo(host: AndroidMessageHost, version: string): MixdogNativeInfo {
  const cached = androidWrappers.get(host);
  if (cached) return cached;
  let nextId = 1;
  const pending = new Map<number, (result: unknown) => void>();
  host.onmessage = (event) => {
    try {
      const reply = JSON.parse(String(event.data)) as { id?: number; result?: unknown };
      const settle = typeof reply.id === 'number' ? pending.get(reply.id) : undefined;
      if (settle) settle(reply.result);
    } catch {
      /* not ours */
    }
  };
  const info: MixdogNativeInfo = {
    platform: 'android',
    version,
    call: ((method: string, args?: unknown) =>
      new Promise<unknown>((resolve, reject) => {
        const id = nextId++;
        // A save location or share sheet waits on the user, not the bridge.
        const timeoutMs = NATIVE_FILE_SAVE_INTERACTIVE_CALLS.has(method as keyof NativeFileSaveCalls)
          ? NATIVE_FILE_SAVE_INTERACTIVE_TIMEOUT_MS
          : ANDROID_CALL_TIMEOUT_MS;
        const timer = setTimeout(() => {
          pending.delete(id);
          reject(new Error('Native bridge did not answer.'));
        }, timeoutMs);
        pending.set(id, (result) => {
          clearTimeout(timer);
          pending.delete(id);
          resolve(result);
        });
        host.postMessage(JSON.stringify({ id, method, args: args ?? {} }));
      })) as MixdogNativeInfo['call'],
  };
  androidWrappers.set(host, info);
  return info;
}

export function nativeAppInfo(): MixdogNativeInfo | null {
  if (typeof window === 'undefined') return null;
  const scope = window as unknown as {
    mixdogNative?: MixdogNativeInfo;
    MixdogNativeHost?: AndroidMessageHost;
  };
  const injected = scope.mixdogNative;
  if (injected && (injected.platform === 'ios' || injected.platform === 'android')) return injected;
  const userAgent = typeof navigator === 'undefined' ? '' : navigator.userAgent;
  const tagged = new RegExp(`${NATIVE_APP_USER_AGENT_TOKEN}(\\S+)`, 'u').exec(userAgent);
  const version = tagged?.[1] ?? '';
  const host = scope.MixdogNativeHost;
  if (host && typeof host.postMessage === 'function') return androidInfo(host, version);
  if (tagged) return { platform: /Android/iu.test(userAgent) ? 'android' : 'ios', version };
  return null;
}

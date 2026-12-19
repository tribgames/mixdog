import type { DesktopApi, DesktopUpdaterState } from '../shared/contract';
import { type MixdogNativeInfo, nativeAppInfo } from '../shared/native-app';
import { saveUrlOnDevice } from './file-download-transfer';
import { openImageLightbox } from './image-lightbox-host';
import { normalizeRemoteExternalUrl } from './remote-pairing-recovery';
import { linkFileName } from './text-format';

const DISABLED_UPDATER: DesktopUpdaterState = { status: 'disabled' };
// Recoverable trash is an Electron API a host without remoteParity cannot
// reach. Reporting that keeps a remote action honest instead of doing nothing.
const DESKTOP_ONLY_TRASH = 'Moving items to the trash is available in the desktop app only.';

/** What a host that does not advertise `remoteParity` gets for the methods it
 *  lacks (it answers `unknown method`). The shim picks these per call. */
export const LEGACY_HOST_FALLBACKS = {
  getUpdaterState: (): Promise<DesktopUpdaterState> => Promise.resolve(DISABLED_UPDATER),
  checkForDesktopUpdate: (): Promise<DesktopUpdaterState> => Promise.resolve(DISABLED_UPDATER),
  showDesktopUpdate: (): Promise<DesktopUpdaterState> => Promise.resolve(DISABLED_UPDATER),
  trashProjectEntry: (): Promise<void> => Promise.reject(new Error(DESKTOP_ONLY_TRASH)),
  browserReleasePage: (): Promise<void> => Promise.resolve(),
};

interface NativeExternalOpen {
  info: MixdogNativeInfo;
  /** `capable` holds the shell's answer once this is true. */
  settled: boolean;
  capable: boolean;
  probe: Promise<boolean>;
}

let nativeExternalOpen: NativeExternalOpen | null = null;

/** Asks the phone app's shell once whether it opens web pages itself. Asked
 *  ahead of any tap: a shell without it must still get window.open inside the
 *  tap, so its answer has to be known when the tap lands. */
export function probeNativeExternalOpen(): NativeExternalOpen | null {
  const info = nativeAppInfo();
  const call = info?.call;
  if (!info || !call) return null;
  if (nativeExternalOpen?.info === info) return nativeExternalOpen;
  const probe = call('getNativeCapabilities').then(
    (capabilities) => capabilities?.openExternal === 1,
    () => false
  );
  const state: NativeExternalOpen = { info, settled: false, capable: false, probe };
  void probe.then((capable) => {
    state.capable = capable;
    state.settled = true;
  });
  nativeExternalOpen = state;
  return state;
}

function openInBrowser(target: string): void {
  try {
    window.open(target, '_blank', 'noopener');
  } catch {
    /* popup blocked */
  }
}

async function openNatively(native: NativeExternalOpen, target: string): Promise<void> {
  if (await native.probe) {
    try {
      if (await native.info.call?.('openExternalUrl', { url: target })) return;
    } catch {
      /* bridge failed: the browser path below */
    }
  }
  openInBrowser(target);
}

type RemoteBrowserFallbacks = Pick<
  DesktopApi,
  | 'chooseProject'
  | 'chooseFile'
  | 'chooseFiles'
  | 'openProjectInExplorer'
  | 'openExternal'
  | 'folderPathForFile'
  | 'rendererReady'
  | 'openAttachmentImage'
  | 'saveFileAs'
  | 'getZoomFactor'
  | 'setZoomFactor'
  | 'onZoomFactorChanged'
  | 'applyTitleBarTheme'
  | 'setTitleBarDim'
  | 'quit'
>;

export const REMOTE_BROWSER_FALLBACKS: RemoteBrowserFallbacks = {
  chooseProject: () => Promise.resolve(null),
  chooseFile: () => Promise.resolve(null),
  chooseFiles: () => Promise.resolve(null),
  openProjectInExplorer: () => Promise.resolve(),
  openExternal: (url) => {
    const target = normalizeRemoteExternalUrl(url);
    if (!target) return Promise.reject(new TypeError('url protocol is unsupported.'));
    // The app's shell opens it natively, so a sign-in link that opens after an
    // await still opens; elsewhere window.open runs within the tap.
    const native = probeNativeExternalOpen();
    if (native && (!native.settled || native.capable)) return openNatively(native, target);
    openInBrowser(target);
    return Promise.resolve();
  },
  // Only Electron's webUtils can name an OS-dropped file. A browser drop
  // carries the File itself, which the composer reads without a path.
  folderPathForFile: () => '',
  // No perfLog: the Composer's keystroke paint sampler keys on its presence,
  // and a phone should not pay a double-rAF per keystroke to feed a no-op.
  rendererReady: () => {},
  openAttachmentImage: (dataUrl, name) => {
    return openImageLightbox({ src: String(dataUrl), name: name || 'image' });
  },
  // No dialog of ours to show, and the host's would appear on another
  // machine: the bytes are fetched and saved on this device (native save,
  // share sheet or download link).
  saveFileAs: async (source, suggestedName) => {
    if (!/^(?:data|https?):/i.test(source)) throw new TypeError('url protocol is unsupported.');
    // Fetched, then saved through this device's sink; the answer is the real
    // outcome (a dismissed share sheet is not a save). A cross-origin URL
    // that refuses CORS fails here instead of navigating the app away.
    const result = await saveUrlOnDevice(source, suggestedName || linkFileName(source));
    return result !== 'dismissed';
  },
  getZoomFactor: () => Promise.resolve(1),
  setZoomFactor: () => {
    document.documentElement.style.removeProperty('zoom');
    try {
      window.localStorage.removeItem('mixdog.web-zoom');
    } catch {
      /* private storage */
    }
    return Promise.resolve(1);
  },
  onZoomFactorChanged: () => () => {},
  applyTitleBarTheme: () => Promise.resolve(),
  setTitleBarDim: () => Promise.resolve(),
  quit: () => Promise.resolve(),
};

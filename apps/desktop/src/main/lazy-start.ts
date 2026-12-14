import type { VisualizeIpcHost } from './ipc-visualize';
import type { DesktopVisualize } from './visualize/host';

export function createVisualizeIpcProxy({
  ensure,
  started,
  hasVersions,
  startBridge,
}: {
  ensure(): Promise<DesktopVisualize>;
  started(): boolean;
  hasVersions(): boolean;
  startBridge(): Promise<void>;
}): VisualizeIpcHost {
  return {
    snapshot: async () => (started() ? (await ensure()).snapshot() : []),
    hydrateShown: async () => {
      // Kept files imply a discoverable command bridge, not live or parked tabs in this process.
      if (!started() && hasVersions()) await startBridge();
      if (started()) await (await ensure()).hydrateShown();
    },
    command: async (command) => (await ensure()).command(command),
    paneText: async (sessionId, tabId, index) => (await ensure()).paneText(sessionId, tabId, index),
    paneFile: async (sessionId, tabId, index) => (await ensure()).paneFile(sessionId, tabId, index),
    setPanelSize: async (size) => (await ensure()).setPanelSize(size),
    attachFeedback: async (sessionId, tabId) => (await ensure()).attachFeedback(sessionId, tabId),
    captureRect: async (rect) => (await ensure()).captureRect(rect),
    consumeChoiceGesture: async (target) => (await ensure()).consumeChoiceGesture(target),
  };
}

export interface StartedHost {
  setBridgeEnabled(enabled: boolean): void;
}

export interface StartedBridge {
  startBridge(): void;
  stopBridge(): Promise<void>;
}

export interface ComputerStartOptions<Mod, Host extends StartedHost, Bridge extends StartedBridge> {
  load(): Promise<Mod>;
  createHost(mod: Mod): Host;
  /** The loopback bridge; it listens only while the setting is on. */
  createBridge(mod: Mod): Bridge;
  /** The app is closing: nothing more starts. */
  closing(): boolean;
  /** The host was just created. */
  onHost?(mod: Mod, host: Host): void;
  onBridgeStopFailed(error: unknown): void;
}

/** Computer Use's host and loopback bridge, both started on first use; the
 *  setting only enables or tears down what already runs. */
export function createComputerStart<Mod, Host extends StartedHost, Bridge extends StartedBridge>(
  options: ComputerStartOptions<Mod, Host, Bridge>
) {
  let enabled = false;
  let host: Host | null = null;
  let bridge: Bridge | null = null;
  let starting: Promise<Host | null> | null = null;

  const applyBridge = (): void => {
    if (!bridge) return;
    if (enabled) bridge.startBridge();
    else void bridge.stopBridge().catch(options.onBridgeStopFailed);
  };

  const ensureHost = (): Promise<Host | null> => {
    if (options.closing()) return Promise.resolve(null);
    if (host) return Promise.resolve(host);
    starting ??= (async () => {
      const mod = await options.load();
      if (options.closing()) return null;
      bridge ??= options.createBridge(mod);
      const created = options.createHost(mod);
      host = created;
      created.setBridgeEnabled(enabled);
      options.onHost?.(mod, created);
      applyBridge();
      return created;
    })().finally(() => {
      starting = null;
    });
    return starting;
  };

  return {
    host: (): Host | null => host,
    bridge: (): Bridge | null => bridge,
    /** The start in progress, if any. */
    pending: (): Promise<Host | null> | null => starting,
    enabled: (): boolean => enabled,
    ensureHost,
    /** The host for an agent command: none while the setting is off, before or after the start. */
    async forCommand(): Promise<Host | null> {
      if (!enabled) return null;
      const started = await ensureHost();
      return enabled ? started : null;
    },
    setEnabled(next: boolean): void {
      enabled = next;
      applyBridge();
      host?.setBridgeEnabled(next);
    },
  };
}

export interface LoginPopupStartOptions<Popup> {
  /** Starts the in-app browser host, which restores the saved cookies and saves new ones; rejects without a window. */
  startHost(): Promise<unknown>;
  /** The sign-in popup; it signs in on the host's session when there is one, else on the bare partition. */
  createPopup(): Promise<Popup>;
  onHostFailed(error: unknown): void;
}

/** The browser sign-in popup counts as a use of the in-app browser: the host starts before the popup opens. */
export function createLoginPopupStart<Popup>(options: LoginPopupStartOptions<Popup>) {
  let popup: Popup | null = null;
  let pending: Promise<Popup> | null = null;
  return {
    current: (): Popup | null => popup,
    /** A popup exists or is being made. */
    started: (): boolean => popup !== null || pending !== null,
    ensure(): Promise<Popup> {
      if (popup) return Promise.resolve(popup);
      pending ??= options
        .startHost()
        .then(() => undefined, options.onHostFailed)
        .then(() => options.createPopup())
        .then((created) => {
          popup = created;
          return created;
        })
        .finally(() => {
          pending = null;
        });
      return pending;
    },
  };
}

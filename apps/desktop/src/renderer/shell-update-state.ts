import { hasUnsentInput, installUnsentInputWatch } from './unsent-input';

// Installed before the async app imports. Worker notifications are retained
// until React subscribes, and a version query repairs notifications sent even
// before this module was evaluated.
export const SHELL_UPDATE_MESSAGE = 'mixdog:shell-updated';
const SHELL_CHECK_MESSAGE = 'mixdog:shell-check';
const SHELL_REFRESH_MESSAGE = 'mixdog:shell-refresh';
const SHELL_UNAVAILABLE_MESSAGE = 'mixdog:shell-unavailable';
/** At most one release probe per foreground return in this window. */
const SHELL_REFRESH_INTERVAL_MS = 60_000;
/** The browser may end the worker mid-download, and nothing tells the page; boot.js gives a start the same time. */
const SERVED_RELEASE_WAIT_MS = 30_000;
let lastRefreshAt = -Infinity;
let pending = false;
let bootFailed = false;
let installed = false;
let reloading = false;
let updateVersion = '';
const listeners = new Set<() => void>();
/** Refused pages waiting to hear whether the release their PC is served with is on the device. */
const servedReleaseWaits = new Set<(stored: boolean) => void>();

function currentVersion(): string {
  return document.querySelector<HTMLMetaElement>('meta[name="mixdog-shell-version"]')?.content ?? '';
}

/** Reloads onto the announced release, once: a reload that ends on this same page again must not start a loop. Never over
 *  unsent input: false then, and the try is not spent. */
export function reloadForShellUpdate(): boolean {
  if (reloading) return true;
  if (hasUnsentInput()) return false;
  const key = 'mixdog.shell-recovery-version';
  const step = `${window.location.pathname} ${currentVersion()} ${updateVersion}`;
  try {
    if (window.sessionStorage.getItem(key) === step) return false;
    window.sessionStorage.setItem(key, step);
  } catch {
    return false;
  }
  reloading = true;
  window.location.reload();
  return true;
}

function recoverBoot(): void {
  if (bootFailed && pending && updateVersion) reloadForShellUpdate();
}

function checkShellUpdate(): void {
  const controller = navigator.serviceWorker?.controller;
  controller?.postMessage({ type: SHELL_CHECK_MESSAGE, version: currentVersion() });
}

export function installShellUpdateState(): void {
  installUnsentInputWatch();
  if (installed || typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return;
  installed = true;
  navigator.serviceWorker.addEventListener('message', (event: MessageEvent) => {
    const data = event.data as { type?: unknown; version?: unknown } | null;
    if (data?.type === SHELL_UNAVAILABLE_MESSAGE) settleServedRelease(false);
    if (data?.type !== SHELL_UPDATE_MESSAGE) return;
    if (typeof data.version === 'string' && data.version && data.version === currentVersion()) {
      settleServedRelease(false);
      return;
    }
    updateVersion = typeof data.version === 'string' ? data.version : '';
    pending = true;
    for (const listener of [...listeners]) listener();
    recoverBoot();
    settleServedRelease(true);
  });
  navigator.serviceWorker.addEventListener('controllerchange', checkShellUpdate);
  checkShellUpdate();
  // An installed app kept open is never navigated, so the worker never
  // re-fetched its document and a deploy never reached it. Returning to the
  // foreground refreshes the worker script and asks for the current release.
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState !== 'visible') return;
    const now = Date.now();
    if (now - lastRefreshAt < SHELL_REFRESH_INTERVAL_MS) return;
    lastRefreshAt = now;
    void refreshShellRelease();
  });
}

async function refreshShellRelease(): Promise<void> {
  try {
    const registration = await navigator.serviceWorker.getRegistration();
    await registration?.update();
  } catch {
    /* offline: the controller below may still answer */
  }
  navigator.serviceWorker.controller?.postMessage({ type: SHELL_REFRESH_MESSAGE });
}

function settleServedRelease(stored: boolean): void {
  for (const settle of [...servedReleaseWaits]) settle(stored);
}

/** For a page its PC refused as another version: has the worker store the release the relay serves for that PC now, and
 *  reloads onto it. False when this page stays: no worker, nothing newer to be had, or unsent input it would take. */
export function adoptServedRelease(): Promise<boolean> {
  const controller = typeof navigator === 'undefined' ? null : navigator.serviceWorker?.controller;
  if (!controller || hasUnsentInput()) return Promise.resolve(false);
  installShellUpdateState();
  return new Promise((resolve) => {
    const settle = (stored: boolean): void => {
      window.clearTimeout(timer);
      servedReleaseWaits.delete(settle);
      resolve(stored && reloadForShellUpdate());
    };
    const timer = window.setTimeout(() => settle(false), SERVED_RELEASE_WAIT_MS);
    servedReleaseWaits.add(settle);
    controller.postMessage({ type: SHELL_REFRESH_MESSAGE });
  });
}

export function subscribeShellUpdate(listener: () => void): () => void {
  installShellUpdateState();
  listeners.add(listener);
  if (pending) listener();
  checkShellUpdate();
  return () => {
    listeners.delete(listener);
  };
}

export function recoverShellBootstrap(): void {
  bootFailed = true;
  installShellUpdateState();
  checkShellUpdate();
  recoverBoot();
}

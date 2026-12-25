import { BarcodeFormat, BarcodeScanner } from '@capacitor-mlkit/barcode-scanning';
import { App } from '@capacitor/app';
import { Browser } from '@capacitor/browser';
import { Capacitor, CapacitorCookies, CapacitorHttp } from '@capacitor/core';
import { Preferences } from '@capacitor/preferences';
import {
  DEFAULT_RELAY_ORIGIN,
  emptyHostBook,
  extractPairingLink,
  fetchHostPresence,
  forgetHost,
  forgottenPcCookie,
  pairingTextFromAppUrl,
  parseCodeInput,
  redeemCode,
  readHostBook,
  type HostBook,
  type PairedHost,
} from './hosts.ts';
import { createNativeFetch } from './native-fetch.ts';
import { openHostFlow } from './open-host.ts';
import { originsOfBook } from './origins.ts';
import { syncPickerNativeTheme } from './picker-theme.ts';
import { nativeAppInfo } from '../../desktop/src/shared/native-app.ts';
import { uiLanguageForLocale } from '../../desktop/src/shared/ui-language.ts';
import {
  openForgetDialog,
  pairingBackAction,
  previewFromLocation,
  renderPairing,
  stringsFor,
  stateForPreview,
  trackKeyboardInset,
  viewFor,
  type Action,
  type ResultKind,
  type ScreenState,
  type Step,
  type UpdatePhase,
} from './pairing-ui.ts';

/** Code redemption goes through the native HTTP stack: the bundled page is a
 *  different origin from the relay, and a relay without the endpoint answers
 *  without CORS headers, which the WebView would report as a network failure
 *  instead of "update the PC". */
const nativeFetch = createNativeFetch((options) => CapacitorHttp.request(options));
const relayFetch: typeof fetch = (input, init) =>
  Capacitor.isNativePlatform() ? nativeFetch(input, init) : fetch(input, init);

const HOSTS_KEY = 'mixdog.hosts';

/** The native self-update bridge (MixdogAppUpdater). Android only; the update
 *  state lives natively, this screen only mirrors it. */
interface AppUpdateReply {
  status: string;
  version?: string;
  receivedBytes?: number;
  totalBytes?: number;
  dismissed?: boolean;
}
type UpdateCall = (method: string, args?: unknown) => Promise<unknown>;
/** Statuses the pairing screen offers an update for. */
const OFFERABLE_STATUSES = new Set(['available', 'downloading', 'ready', 'needs-permission', 'installing', 'failed']);
/** Fallback when the in-app update cannot run and the native side has no URL. */
const RELEASES_URL = 'https://github.com/tribgames/mixdog/releases';

async function updateBridge(method: string, args?: unknown): Promise<unknown> {
  const info = nativeAppInfo() as unknown as { call?: UpdateCall } | null;
  if (!info?.call) throw new Error('Native bridge unavailable.');
  return info.call(method, args);
}

const strings = stringsFor(navigator.language);
document.documentElement.lang = uiLanguageForLocale(navigator.language) ?? 'en';
syncPickerNativeTheme();
window.addEventListener('pageshow', () => syncPickerNativeTheme());

const screen = document.getElementById('screen') as HTMLElement;
trackKeyboardInset(screen);
let book: HostBook = emptyHostBook();
// Which saved PCs their relays last reported online (by host URL).
let presence = new Map<string, boolean>();
// The page Android Back returns to, as MainActivity `openHostPicker` names it.
const behind = new URLSearchParams(window.location.search).get('from') ?? '';
let closeForget: (() => void) | null = null;
let ui: ScreenState = { step: 'start' };
let codeValue = '';
let previewing = false;
// The user pressed "Download update": the flow runs download → install.
let updateRequested = false;
// Boot is opening the saved host; a late update offer must not interrupt it.
let launching = false;
// Last native update status seen, to tell a finished download from a re-read.
let lastUpdateStatus = '';
let redeeming = false;
// One generation for every open (launch, saved-PC tap, QR, code): each open
// takes a new one and so supersedes any older one, Cancel bumps it, and only
// the current generation may save the book or navigate.
let openGeneration = 0;
/** How long the bundled screen may sit on "waiting" after asking to open the
 *  relay page; a page that loads replaces this one well before that. */
const NAVIGATION_TIMEOUT_MS = 20_000;
let navigationWatchdog = 0;
// Reopening a saved PC keeps #screen blank (the page background) until the
// picker is actually needed; this stays false until the first render.
let drawn = false;
let navigating = false;

function render(): void {
  drawn = true;
  if (!previewing) armBack(pairingBackAction(ui) !== null);
  // The start step lists the saved PCs (a preview brings its own).
  const state: ScreenState = previewing
    ? ui
    : {
        ...ui,
        pcs: book.hosts.map((host) => ({
          url: host.url,
          name: host.name,
          last: host.url === book.last,
          online: presence.get(host.url),
        })),
      };
  renderPairing(screen, { view: viewFor(state, strings), state, strings, codeValue }, hooks);
}

async function readPresence(): Promise<void> {
  presence = await fetchHostPresence(book.hosts, relayFetch);
}

// The PC a launch opened by itself that has not connected since (kept natively).
let pendingLaunch = '';
const deviceIdOf = (url: string): string => book.hosts.find((host) => host.url === url)?.deviceId ?? '';
const opensLast = (): boolean =>
  book.last !== '' && !(book.hosts.length > 1 && pendingLaunch !== '' && pendingLaunch === deviceIdOf(book.last));

async function readPendingLaunch(): Promise<void> {
  try {
    pendingLaunch = (await nativeAppInfo()?.call?.('getPendingLaunch')) ?? '';
  } catch {
    // Without the bridge no launch is held back.
  }
}

async function setPendingLaunch(hostId: string): Promise<void> {
  pendingLaunch = hostId;
  try {
    await nativeAppInfo()?.call?.('setPendingLaunch', { hostId });
  } catch {
    // Without the bridge the native side keeps its last value.
  }
}

/** Open the last PC at once. With others saved, a PC the relay then reports not connected brings the saved-PC list back
 *  (`OFFLINE_LIST_MARK`), which opens nothing by itself; one that never connects gives the list at the next launch. */
async function launch(): Promise<void> {
  const attempt = ++openGeneration;
  launching = true;
  try {
    await openHost(book.last, undefined, attempt, book.hosts.length > 1);
  } catch {
    // Opening the saved PC failed: fall through to the picker.
  }
  launching = false;
  if (!navigating && attempt === openGeneration) render();
}

/** A tap on a saved PC. One open at a time: the rows wait (the tapped one
 *  shows it is connecting) until it navigates or is cancelled. */
async function openSaved(url: string): Promise<void> {
  if (previewing || ui.opening || redeeming) return;
  const attempt = ++openGeneration;
  ui = { ...ui, opening: url, error: '' };
  armBack(true);
  render();
  try {
    await openHost(url, undefined, attempt);
  } catch {
    // Could not save the choice: the list takes taps again.
  }
  if (attempt === openGeneration && !navigating) {
    ui = { ...ui, opening: undefined };
    render();
  }
}

/** A tap on a saved PC's trash button: ask first. */
function askForget(url: string): void {
  const host = book.hosts.find((saved) => saved.url === url);
  if (!host || previewing || ui.opening || redeeming || ui.forgetting) return;
  ui = { ...ui, forgetting: url };
  armBack(true);
  closeForget = openForgetDialog(screen, host, strings, {
    onClose: () => {
      ui = { ...ui, forgetting: undefined };
      armBack(pairingBackAction(ui) !== null);
    },
    onForget: () => void forgetSaved(host),
  });
}

/** Take a PC off this phone; neither the PC nor its relay is asked. */
async function forgetSaved(host: PairedHost): Promise<void> {
  const previous = book;
  const mine = forgetHost(book, host.url);
  book = mine;
  // An open of this very PC (a scanned code, a pairing link) may still be on its way.
  if (previous.last === host.url) cancelOpen();
  else render();
  try {
    await saveBook();
  } catch {
    // Still stored, so still listed.
    if (book === mine) {
      book = previous;
      render();
    }
    return;
  }
  // Both at once: the app may end before either has answered.
  await Promise.all([
    syncOrigins(),
    CapacitorCookies.setCookie(forgottenPcCookie(host, Date.now())).catch(() => undefined),
  ]);
}

/** Stop whatever open is running and return to the first screen. */
function cancelOpen(): void {
  if (navigating || ui.step === 'waiting' || ui.step === 'waiting-offline' || ui.opening) window.stop();
  openGeneration += 1;
  redeeming = false;
  navigating = false;
  window.clearTimeout(navigationWatchdog);
  go('start');
}

// Android Back (MainActivity BACK_SCRIPT) pops the current history entry when
// its state has `mixdogBack` set. This page keeps at most ONE entry of its
// own above the load entry, pushed the first time the screen leaves the plain
// list, and only ever retargets it with replaceState: `mixdogBack: true`
// while Back should cancel (code, scan result, waiting, a saved-PC open, the
// forget question) or the page behind this one is of a PC no longer saved,
// false on the plain list. The page itself never traverses history, so no
// traversal of its own can arrive late and cancel a newer step.
let backEntry = false; // our entry is the current history entry
let backArmed = false;
const behindForgotten = (): boolean =>
  behind !== '' &&
  !behind.startsWith(`${window.location.origin}/`) &&
  !book.hosts.some((host) => behind.startsWith(host.url));
function armBack(wanted: boolean): void {
  const on = wanted || behindForgotten();
  if (!backEntry) {
    if (!on) return;
    window.history.pushState({ mixdogBack: true }, '');
    backEntry = true;
  } else if (on !== backArmed) {
    window.history.replaceState({ mixdogBack: on }, '');
  }
  backArmed = on;
}
// Only Back leaves our entry (to the load entry below it). An armed entry
// closes the forget question, dismisses the update offer or cancels the
// current flow; the next step that needs Back pushes the one entry again.
window.addEventListener('popstate', () => {
  const state = window.history.state as { mixdogBack?: unknown } | null;
  if (!backEntry || typeof state?.mixdogBack === 'boolean') return;
  backEntry = false;
  const armed = backArmed;
  backArmed = false;
  if (!armed) return;
  const action = pairingBackAction(ui);
  if (action === 'close-forget') closeForget?.();
  else if (action === 'dismiss-update') onAction('update-later');
  else if (action === null && behindForgotten()) {
    armBack(true);
    void App.minimizeApp();
  } else cancelOpen();
});

function go(step: Step, extra: { result?: ResultKind; error?: string } = {}): void {
  ui = { ...ui, step, result: extra.result, error: extra.error ?? '', busy: false, opening: undefined };
  armBack(!previewing && pairingBackAction(ui) !== null);
  render();
}

async function loadBook(): Promise<void> {
  book = readHostBook((await Preferences.get({ key: HOSTS_KEY })).value);
}

async function saveBook(): Promise<void> {
  await Preferences.set({ key: HOSTS_KEY, value: JSON.stringify(book) });
}

/** Tell the native side which relay origins may load (it persists them and
 *  refuses navigation to anything else) and which PCs are saved (a
 *  notification from any other is not shown; on iOS, not its text; each one's
 *  link names the relay whose pages may use its stored-view key). Must finish
 *  before navigating. */
async function syncOrigins(): Promise<void> {
  try {
    await nativeAppInfo()?.call?.('setAllowedOrigins', {
      origins: originsOfBook(book),
      hostIds: book.hosts.map((host) => host.deviceId),
      pcs: book.hosts.map((host) => host.url),
    });
  } catch {
    // Without the bridge the native side keeps its last list.
  }
}

async function openHost(
  url: string,
  redeemed: { name: string; ticket: string } | undefined,
  attempt: number,
  listIfOffline = false
): Promise<void> {
  await openHostFlow(
    {
      getBook: () => book,
      setBook: (next) => {
        book = next;
      },
      saveBook,
      syncOrigins: async () => {
        await Promise.all([syncOrigins(), setPendingLaunch(listIfOffline ? deviceIdOf(url) : '')]);
      },
      isCurrent: () => attempt === openGeneration,
      onRedeemed: (name) => {
        ui = { ...ui, pc: name || undefined };
        go('waiting');
      },
      navigate: (target) => {
        navigating = true;
        void nativeAppInfo()
          ?.call?.('pickerLeft')
          .catch(() => undefined);
        window.location.href = target;
        // A refused navigation (origin not allowed, handed to the system
        // browser) leaves this page alive: end the wait with an error + retry.
        window.clearTimeout(navigationWatchdog);
        navigationWatchdog = window.setTimeout(() => {
          if (attempt !== openGeneration) return;
          if (!drawn || ui.opening || ui.step === 'waiting' || ui.step === 'waiting-offline')
            go('result', { result: 'network-error' });
        }, NAVIGATION_TIMEOUT_MS);
      },
      now: Date.now,
    },
    url,
    redeemed,
    listIfOffline
  );
}

/** Code entry: redeem at the relay, then open the host, which asks the PC
 *  for permission. */
async function connectWithCode(): Promise<void> {
  const code = parseCodeInput(codeValue);
  if (!code || redeeming) return;
  redeeming = true;
  const attempt = ++openGeneration;
  ui = { ...ui, busy: true };
  render();
  try {
    const result = await redeemCode(DEFAULT_RELAY_ORIGIN, code, relayFetch);
    if (attempt !== openGeneration) return;
    if (result.ok) {
      await openHost(result.link.url, { name: result.name, ticket: result.ticket }, attempt);
    } else if (result.reason === 'invalid') {
      go('code', { error: strings.codeInvalid });
    } else if (result.reason === 'rate-limited') {
      go('code', { error: strings.codeLimited.replace('{s}', String(result.retryAfter ?? 60)) });
    } else if (result.reason === 'outdated') {
      go('result', { result: 'outdated' });
    } else {
      go('result', { result: 'network-error' });
    }
  } finally {
    if (attempt === openGeneration) {
      redeeming = false;
      ui = { ...ui, busy: false };
    }
  }
}

function isInstallPageUrl(text: string): boolean {
  try {
    const url = new URL(text.trim());
    return url.protocol === 'https:' && /^\/app\/?$/u.test(url.pathname);
  } catch {
    return false;
  }
}

async function connectFrom(text: string): Promise<void> {
  const link = extractPairingLink(text);
  if (!link) {
    // The PC's phone tab shows the install-page QR (`<relay>/app`); pairing
    // from there is by code, so take the user straight to the code step.
    if (isInstallPageUrl(text)) {
      codeValue = '';
      go('code', { error: strings.installQr });
      return;
    }
    go('start', { error: strings.notLink });
    return;
  }
  await openHost(link.url, undefined, ++openGeneration);
}

async function scan(): Promise<void> {
  try {
    if (!(await BarcodeScanner.isSupported()).supported) {
      go('result', { result: 'scan-unavailable' });
      return;
    }
    if ((await BarcodeScanner.requestPermissions()).camera !== 'granted') {
      go('result', { result: 'camera-off' });
      return;
    }
    // Android scans through a Play services module that may not be on the
    // phone yet; fetch it first instead of opening a scanner that is missing.
    if (
      Capacitor.getPlatform() === 'android' &&
      !(await BarcodeScanner.isGoogleBarcodeScannerModuleAvailable()).available
    ) {
      go('start', { error: strings.preparing });
      await BarcodeScanner.installGoogleBarcodeScannerModule();
      return;
    }
    const { barcodes } = await BarcodeScanner.scan({ formats: [BarcodeFormat.QrCode] });
    const value = barcodes[0]?.rawValue ?? '';
    if (value) await connectFrom(value);
  } catch (error) {
    // Closing the scanner is not a failure.
    if (!/cancel/iu.test(String((error as Error)?.message ?? error))) {
      go('start', { error: strings.scanFailed });
    }
  }
}

function updatePhaseOf(status: string, requested: boolean): UpdatePhase {
  if (status === 'downloading' || (status === 'available' && requested)) return 'downloading';
  // A finished download ('ready', or 'needs-permission' waiting on settings) offers Install.
  if (status === 'ready' || status === 'needs-permission') return 'downloaded';
  if (status === 'installing') return 'installing';
  if (status === 'failed') return 'failed';
  return 'available';
}

/** Mirror the native update state into the screen. */
function applyUpdate(state: AppUpdateReply | null): void {
  const version = state?.version;
  if (!state || !version || state.dismissed || !OFFERABLE_STATUSES.has(state.status)) {
    if (ui.update) ui = { ...ui, update: undefined };
    return;
  }
  const phase = updatePhaseOf(state.status, updateRequested);
  const percent =
    phase === 'downloading' && state.totalBytes && state.receivedBytes !== undefined
      ? Math.min(100, Math.floor((state.receivedBytes / state.totalBytes) * 100))
      : undefined;
  const current = ui.update;
  if (current?.version === version && current.phase === phase && current.percent === percent) return;
  ui = { ...ui, update: { version, phase, percent } };
}

async function readUpdate(method: string, args?: unknown): Promise<AppUpdateReply | null> {
  try {
    const state = (await updateBridge(method, args)) as AppUpdateReply | null;
    return state && typeof state.status === 'string' ? state : null;
  } catch {
    return null;
  }
}

/** The native lookup/download changed: refresh the offer, and carry on with an
 *  update the user already asked for. */
async function onUpdateEvent(): Promise<void> {
  await advanceUpdate(await readUpdate('getAppUpdate'));
}

async function advanceUpdate(state: AppUpdateReply | null): Promise<void> {
  const previous = lastUpdateStatus;
  lastUpdateStatus = state?.status ?? '';
  if (!updateRequested) {
    if (launching) return;
    const before = ui.update;
    applyUpdate(state);
    if (ui.step === 'start' && ui.update !== before) render();
    return;
  }
  if (!state || state.status === 'failed') {
    // No automatic browser: the screen offers retry and "Get in browser".
    updateRequested = false;
    if (state) applyUpdate(state);
    else if (ui.update) ui = { ...ui, update: { version: ui.update.version, phase: 'failed' } };
    render();
    return;
  }
  if (state.status === 'ready') {
    if (previous === 'installing') {
      // The installer closed without replacing the app: the button works again.
      updateRequested = false;
    } else if (previous !== 'ready') {
      // Download finished, or back from the "install unknown apps" settings.
      const next = await readUpdate('installAppUpdate');
      lastUpdateStatus = next?.status ?? lastUpdateStatus;
      state = next ?? state;
    }
  }
  applyUpdate(state);
  render();
}

/** Last resort when the in-app update cannot run: the release APK in the browser. */
async function openUpdateInBrowser(): Promise<void> {
  updateRequested = false;
  let opened = false;
  try {
    opened = (await updateBridge('openAppUpdateInBrowser')) === true;
  } catch {
    // Without the bridge, fall through to the releases page.
  }
  if (!opened) await Browser.open({ url: RELEASES_URL });
  applyUpdate(await readUpdate('getAppUpdate'));
  render();
}

async function getUpdate(): Promise<void> {
  updateRequested = true;
  // Already downloaded, or back from the settings screen without the permission: install.
  if (lastUpdateStatus === 'ready' || lastUpdateStatus === 'needs-permission') {
    await advanceUpdate(await readUpdate('installAppUpdate'));
    return;
  }
  lastUpdateStatus = 'available';
  await advanceUpdate(await readUpdate('startAppUpdate'));
}

function dismissUpdate(): void {
  const version = ui.update?.version;
  updateRequested = false;
  if (version) void readUpdate('dismissAppUpdate', { version });
  ui = { ...ui, update: undefined };
  if (!previewing) armBack(pairingBackAction(ui) !== null);
}

const manage = new URLSearchParams(window.location.search).has('manage');

function onAction(id: Action['id']): void {
  if (previewing) return;
  switch (id) {
    case 'scan':
      void scan();
      break;
    case 'enter-code':
      codeValue = '';
      go('code');
      break;
    case 'connect':
      void connectWithCode();
      break;
    case 'cancel':
      cancelOpen();
      break;
    case 'retry':
      go('start');
      break;
    case 'update-get':
    case 'update-retry':
      if (ui.update?.phase !== 'downloading' && ui.update?.phase !== 'installing') void getUpdate();
      break;
    case 'update-browser':
      void openUpdateInBrowser();
      break;
    case 'update-later':
      dismissUpdate();
      if (!manage && !ui.opening && opensLast()) void launch();
      else render();
      break;
  }
}

const hooks = {
  onAction,
  onCodeInput(digits: string) {
    codeValue = digits;
  },
  onOpenHost(url: string) {
    void openSaved(url);
  },
  onForgetHost: askForget,
};

async function boot(): Promise<void> {
  // Screenshot switch: `?mxPairingPreview=<state>` renders one step with no
  // network, only when localStorage `mixdog.debug.pairingPreview` is "1".
  const preview = previewFromLocation(window.location.search, window.localStorage);
  if (preview) {
    previewing = true;
    ui = stateForPreview(preview, strings);
    render();
    return;
  }
  await loadBook();
  // With a saved PC and nothing to manage, the picker would only flash while
  // the origins sync and the page loads: draw it only if something needs it.
  if (manage || !book.last) render();
  // A list the user reached holds no later launch back.
  await Promise.all([syncOrigins(), manage ? setPendingLaunch('') : readPendingLaunch()]);
  void App.addListener('appUrlOpen', ({ url }) => {
    const text = pairingTextFromAppUrl(url);
    if (text !== null) void connectFrom(text);
  });

  // Only Android sideloads: iOS updates arrive through TestFlight. The native
  // side owns the release lookup; the launch only reads its cached state (a
  // notification Allow / Deny lands here too and must not wait on the network)
  // and a lookup that finishes later arrives as a `mixdognativeupdate` event.
  if (Capacitor.getPlatform() === 'android') {
    window.addEventListener('mixdognativeupdate', () => void onUpdateEvent());
    const cached = await readUpdate('getAppUpdate');
    lastUpdateStatus = cached?.status ?? '';
    applyUpdate(cached);
  }
  // A download running by itself does not hold the launch: the PC page shows
  // its progress. Only an offer that needs the user (Install, retry) stops here.
  const holds = ui.update !== undefined && ui.update.phase !== 'downloading';
  if (holds || (!manage && book.last && !opensLast())) render();
  if (!manage && !holds && opensLast()) await launch();
  else if (book.hosts.length > 0) {
    // The list is on screen: mark which saved PCs are online.
    await readPresence();
    if (ui.step === 'start' && !navigating) render();
  }
}

void boot();

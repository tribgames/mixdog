import type { WebContents } from 'electron';

import { CHROME_LIKENESS_SCRIPT, PERMISSION_STATE_PATTERN } from './chrome-likeness';
import { setPageRest } from './page-rest';
import { CDP_REQUEST_TIMEOUT_MS } from './host-types';
import { DIALOG_BRIDGE_PATTERN, DIALOG_BRIDGE_SCRIPT } from './dialog-bridge';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserFetchPattern } from './intercept';
import type { createBrowserCdpExecution } from './cdp-execution';

export type BrowserCdpSend = ReturnType<typeof createBrowserCdpExecution>['sendCdp'];

/** Root-session browser-process CDP dispatch that bypasses the page-execution
 *  fence (for domains like WebAuthn that never touch renderer execution). */
type BrowserProcessCdpSend = <T>(
  guest: WebContents,
  cdp: Electron.Debugger,
  method: string,
  params?: Record<string, unknown>,
  timeoutMs?: number,
  signal?: AbortSignal
) => Promise<T>;

/** How long a page keeps its driving domains after the last agent command,
 *  so a task's next step does not pay to bring them back up. */
const BROWSER_DRIVE_LINGER_MS = 60_000;

interface BrowserCdpSessionInitHost {
  state: BrowserGuestStateStore;
  interceptFetchPatterns(guest: WebContents): BrowserFetchPattern[];
  pageGuardScripts?(): string[];
  /** The attached debugger of a guest, once it is up; driving waits on it. */
  guestDebugger?(guest: WebContents): Promise<Electron.Debugger>;
  /** The initialized debugger if already attached, without starting an attach. */
  readyDebugger?(guest: WebContents): Electron.Debugger | undefined;
  /** The attached debugger even while initial setup is still in flight. */
  attachedDebugger?(guest: WebContents): Electron.Debugger | undefined;
  /** Fence-free browser-process CDP send; falls back to `sendCdp` if omitted. */
  sendBrowserCdp?: BrowserProcessCdpSend;
  /** Sends one command past the page-execution fence. */
  dispatchCdp?: BrowserCdpDispatch;
  lingerMs?: number;
}

type BrowserCdpDispatch = ReturnType<typeof createBrowserCdpExecution>['dispatch'];

const NETWORK_BODY_BUFFER_BYTES = 16_000_000;
const NETWORK_RESOURCE_BUFFER_BYTES = 8_000_000;

/** Unverified CTAP2 virtual authenticators installed alongside
 *  `WebAuthn.enable({ enableUI: false })` across all five CDP transports:
 *  - `WebAuthn.enable({ enableUI: false })` binds a virtual environment to the
 *    root FrameTreeNode (covering navigations and descendant frames) and
 *    bypasses native OS authenticator discovery/UI.
 *  - `hasUserVerification: true` with `isUserVerified: false` and
 *    `automaticPresenceSimulation: true` causes Chromium's CTAP 2.0
 *    `VirtualCtap2Device` (which does not advertise `makeCredUvNotRqd`) to
 *    force internal UV on every `credentials.create` — including
 *    `userVerification: 'discouraged'` — and reject immediately with
 *    `CTAP2_ERR_PIN_AUTH_INVALID` (`NotAllowedError`), so no fake credential is
 *    ever created; and every `credentials.get` (discoverable, conditional, or
 *    `allowCredentials` on any transport) rejects immediately with
 *    `CTAP2_ERR_NO_CREDENTIALS` or `CTAP2_ERR_OPERATION_DENIED` (`NotAllowedError`)
 *    instead of waiting out the page's ceremony timeout. */
const WEBAUTHN_SUPPRESSION_TRANSPORTS = ['internal', 'usb', 'nfc', 'ble', 'hybrid'] as const;

const WEBAUTHN_SUPPRESSION_AUTHENTICATORS = WEBAUTHN_SUPPRESSION_TRANSPORTS.map((transport) => ({
  protocol: 'ctap2' as const,
  transport,
  hasResidentKey: true,
  hasUserVerification: true,
  isUserVerified: false,
  automaticPresenceSimulation: true,
}));

type Command = [method: string, params?: Record<string, unknown>];
/** `unknown`: a transition was sent and never acknowledged, so Chromium may
 *  hold either side of it; the next transition starts from a disable. */
type WebAuthnState = 'off' | 'enabled' | 'ready' | 'unavailable' | 'unknown';

/** True only when Chromium's CDP protocol reports that the WebAuthn domain
 *  itself is unavailable on this build/platform (never a timeout, detach,
 *  transport error, or operational failure). */
function isWebAuthnDomainUnavailable(error: unknown): boolean {
  if (!error || typeof error !== 'object') return false;
  if ((error as { code?: unknown }).code === -32601) return true;
  const message = String((error as { message?: unknown }).message ?? error);
  return (
    /'WebAuthn\.[^']+'\s+wasn't found/i.test(message) ||
    /\bMethod not found\b/i.test(message) ||
    /\bUnknown domain\b.*\bWebAuthn\b/i.test(message)
  );
}

interface DriveRecord {
  /** Active agent command/lease holds for diagnostic domains (Runtime/Log/Accessibility). */
  holds: number;
  /** Whether diagnostic domains (Runtime/Log/Accessibility) are currently enabled. */
  domainsOn: boolean;
  dropOnRelease: boolean;
  /** Linger timer for diagnostic domains only; never governs WebAuthn suppression. */
  timer?: NodeJS.Timeout;
  /** Tab ownership for WebAuthn suppression: on from first agent drive until person takeover or close. */
  webAuthnSuppressed: boolean;
  webAuthnState: WebAuthnState;
  webAuthnTransports: Set<string>;
  /** Serializes WebAuthn transitions; never rejects so future transitions can always run. */
  webAuthnQueue: Promise<void>;
  /** Outcome of the latest WebAuthn transition; rejects on unacknowledged failure. */
  webAuthnSync: Promise<void>;
  /** Debugger on which `initializeTargetSession` already ran `syncWebAuthn`. */
  webAuthnInitAttempt?: Electron.Debugger;
}

/** What an agent's work needs and a person browsing does not: script
 *  contexts and console output, the browser log, and the accessibility tree. */
const driveCommands = (on: boolean): Command[] => [
  [on ? 'Runtime.enable' : 'Runtime.disable'],
  [on ? 'Log.enable' : 'Log.disable'],
  [on ? 'Accessibility.enable' : 'Accessibility.disable'],
];
/** The driving domains that carry console output. */
const consoleCommands = (on: boolean): Command[] => driveCommands(on).slice(0, 2);

export function createBrowserCdpSessionInit(host: BrowserCdpSessionInitHost, sendCdp: BrowserCdpSend) {
  const { state, interceptFetchPatterns } = host;
  const lingerMs = host.lingerMs ?? BROWSER_DRIVE_LINGER_MS;
  const sendBrowserCdp: BrowserProcessCdpSend =
    host.sendBrowserCdp ??
    ((guest, cdp, method, params, timeoutMs, signal) => sendCdp(guest, cdp, method, params, timeoutMs, signal));
  const dispatchCdp: BrowserCdpDispatch =
    host.dispatchCdp ??
    (<T>(
      _guest: WebContents,
      cdp: Electron.Debugger,
      method: string,
      params: Record<string, unknown>,
      sessionId?: string
    ) => cdp.sendCommand(method, params, sessionId) as Promise<T>);
  const driving = new WeakMap<WebContents, DriveRecord>();
  /** Pages at rest, which must not count as focused (see emulateFocus). */
  const unfocused = new WeakSet<WebContents>();

  const recordFor = (guest: WebContents): DriveRecord => {
    let record = driving.get(guest);
    if (!record) {
      record = {
        holds: 0,
        domainsOn: false,
        dropOnRelease: false,
        webAuthnSuppressed: false,
        webAuthnState: 'off',
        webAuthnTransports: new Set(),
        webAuthnQueue: Promise.resolve(),
        webAuthnSync: Promise.resolve(),
      };
      driving.set(guest, record);
    }
    return record;
  };

  /** The root session (undefined) and every attached child session. */
  const sessionIdsOf = (guest: WebContents): Array<string | undefined> => [
    undefined,
    ...state.for(guest).cdpSessions.keys(),
  ];

  const resetWebAuthnState = (record: DriveRecord): void => {
    record.webAuthnState = 'off';
    record.webAuthnTransports.clear();
  };

  const liveDebuggerFor = (guest: WebContents): Electron.Debugger | undefined =>
    host.readyDebugger?.(guest) ?? host.attachedDebugger?.(guest);

  /** Keep Chromium's root-frame WebAuthn virtual environment in sync with
   *  `record.webAuthnSuppressed`. Runs through `sendBrowserCdp` (bypassing the
   *  page-execution fence), updates `webAuthnState` only after Chromium
   *  acknowledges each transition, and rejects on any failure except the
   *  protocol reporting the WebAuthn domain itself unavailable. */
  function syncWebAuthn(guest: WebContents, cdp: Electron.Debugger, signal?: AbortSignal): Promise<void> {
    const record = driving.get(guest);
    if (!record) return Promise.resolve();
    const unacknowledged = (method: string, error: unknown): void => {
      record.webAuthnState = 'unknown';
      record.webAuthnTransports.clear();
      state.for(guest).console.recordInternal(`${method} failed: ${(error as Error).message}`);
    };
    /** Returns whether the loop should go on to the wanted side. */
    const disable = async (): Promise<boolean> => {
      try {
        await sendBrowserCdp(guest, cdp, 'WebAuthn.disable', {}, CDP_REQUEST_TIMEOUT_MS, signal);
      } catch (error) {
        if (guest.isDestroyed() || !cdp.isAttached()) {
          resetWebAuthnState(record);
          return false;
        }
        if (isWebAuthnDomainUnavailable(error)) {
          record.webAuthnState = 'unavailable';
          record.webAuthnTransports.clear();
          return false;
        }
        unacknowledged('WebAuthn.disable', error);
        throw error;
      }
      resetWebAuthnState(record);
      return true;
    };
    const step = record.webAuthnQueue.then(async () => {
      for (;;) {
        if (guest.isDestroyed() || !cdp.isAttached()) {
          resetWebAuthnState(record);
          return;
        }
        signal?.throwIfAborted();
        if (record.webAuthnState === 'unknown') {
          if (!(await disable())) return;
          continue;
        }
        const want = record.webAuthnSuppressed;
        if (want) {
          if (record.webAuthnState === 'ready' || record.webAuthnState === 'unavailable') return;
          if (record.webAuthnState === 'off') {
            try {
              await sendBrowserCdp(guest, cdp, 'WebAuthn.enable', { enableUI: false }, CDP_REQUEST_TIMEOUT_MS, signal);
            } catch (error) {
              if (guest.isDestroyed() || !cdp.isAttached()) {
                resetWebAuthnState(record);
                return;
              }
              if (isWebAuthnDomainUnavailable(error)) {
                record.webAuthnState = 'unavailable';
                record.webAuthnTransports.clear();
                return;
              }
              unacknowledged('WebAuthn.enable', error);
              throw error;
            }
            record.webAuthnState = 'enabled';
            if (!record.webAuthnSuppressed || guest.isDestroyed() || !cdp.isAttached()) continue;
            signal?.throwIfAborted();
          }
          const missing = WEBAUTHN_SUPPRESSION_AUTHENTICATORS.filter(
            (options) => !record.webAuthnTransports.has(options.transport)
          );
          const results = await Promise.allSettled(
            missing.map(async (options) => {
              await sendBrowserCdp(
                guest,
                cdp,
                'WebAuthn.addVirtualAuthenticator',
                { options },
                CDP_REQUEST_TIMEOUT_MS,
                signal
              );
              record.webAuthnTransports.add(options.transport);
            })
          );
          if (guest.isDestroyed() || !cdp.isAttached()) {
            resetWebAuthnState(record);
            return;
          }
          if (record.webAuthnTransports.size === WEBAUTHN_SUPPRESSION_AUTHENTICATORS.length) {
            record.webAuthnState = 'ready';
            if (!record.webAuthnSuppressed) continue;
            return;
          }
          if (!record.webAuthnSuppressed) continue;
          const rejected = results.find((result): result is PromiseRejectedResult => result.status === 'rejected');
          if (rejected) {
            // The domain answered `enable`, so it is on whatever this says.
            unacknowledged('WebAuthn.addVirtualAuthenticator', rejected.reason);
            throw rejected.reason;
          }
          return;
        } else {
          if (record.webAuthnState === 'off' || record.webAuthnState === 'unavailable') return;
          if (!(await disable())) return;
          if (record.webAuthnSuppressed) continue;
          return;
        }
      }
    });
    record.webAuthnSync = step;
    record.webAuthnQueue = step.catch(() => undefined);
    return step;
  }

  /** Replay floors per guest and `session|domain` key: every switch that is
   *  turning a session on holds its own, and the highest one held applies. */
  const floorHolds = new WeakMap<WebContents, Map<string, number[]>>();

  function holdReplayFloor(guest: WebContents, key: string, value: number): () => void {
    const floor = state.for(guest).consoleReplay.floor;
    let holds = floorHolds.get(guest);
    if (!holds) {
      holds = new Map();
      floorHolds.set(guest, holds);
    }
    const held = holds.get(key) ?? [];
    holds.set(key, held);
    held.push(value);
    floor.set(key, Math.max(...held));
    return () => {
      held.splice(held.indexOf(value), 1);
      if (held.length) {
        floor.set(key, Math.max(...held));
      } else {
        if (holds.get(key) === held) holds.delete(key);
        floor.delete(key);
      }
    };
  }

  /** Pages whose console a flood switched off, with the newest replayed entry
   *  to skip when it next comes on: all of them while the flood lasts, then
   *  only those from before the next document committed. */
  const replaySkipped = new WeakMap<WebContents, number>();

  /** Switch the driving domains of one session. Turning them on replays what
   *  the page logged meanwhile; entries this host already recorded are
   *  skipped by the event router through the session's replay floor. A
   *  flooded document's console domains stay off. */
  async function switchDriving(
    guest: WebContents,
    cdp: Electron.Debugger,
    on: boolean,
    sessionId?: string,
    signal?: AbortSignal,
    commands: Command[] = driveCommands(on).slice(on && state.peek(guest)?.consoleFlood.tripped ? 2 : 0)
  ): Promise<void> {
    const replay = state.for(guest).consoleReplay;
    const keys = [`${sessionId ?? ''}|runtime`, `${sessionId ?? ''}|log`];
    const skip = replaySkipped.get(guest) ?? Number.NEGATIVE_INFINITY;
    const releases = on
      ? keys.map((key) => holdReplayFloor(guest, key, Math.max(skip, replay.seen.get(key) ?? Number.NEGATIVE_INFINITY)))
      : [];
    try {
      await Promise.allSettled(
        commands.map(([method, params]) =>
          sendCdp(guest, cdp, method, params ?? {}, CDP_REQUEST_TIMEOUT_MS, signal, sessionId)
        )
      );
    } finally {
      for (const release of releases) release();
    }
  }

  /** Every session of the page switched on; a muted stretch ends here once its document is gone. */
  function driveAllSessions(guest: WebContents, cdp: Electron.Debugger, commands?: Command[]): void {
    for (const sessionId of sessionIdsOf(guest)) void switchDriving(guest, cdp, true, sessionId, undefined, commands);
    if (!state.peek(guest)?.consoleFlood.tripped) replaySkipped.delete(guest);
  }

  /** The document flooded its console: its console domains go off, so Chromium
   *  stops sending main every call. Sent past the command fence, which a
   *  settling page may hold for long; the router calls again until it is sent. */
  function muteConsole(guest: WebContents): void {
    const flood = state.peek(guest)?.consoleFlood;
    const live = liveDebuggerFor(guest);
    if (!flood || flood.muted || !live || guest.isDestroyed()) return;
    for (const sessionId of sessionIdsOf(guest)) {
      for (const [method] of consoleCommands(false)) {
        void dispatchCdp(guest, live, method, {}, sessionId).catch(() => undefined);
      }
    }
    flood.muted = true;
    replaySkipped.set(guest, Number.POSITIVE_INFINITY);
  }

  // A committed new document gets its console back once; what the page logs from here on is the new document's.
  state.onChange((guest, event) => {
    if (event.kind !== 'changed' || event.reason !== 'document' || !replaySkipped.has(guest)) return;
    if (state.peek(guest)?.consoleFlood.tripped) return;
    if (replaySkipped.get(guest) === Number.POSITIVE_INFINITY) replaySkipped.set(guest, Date.now());
    const live = liveDebuggerFor(guest);
    // Not driven now: the next drive turns everything on, skipping only the flooded document's replay.
    if (!live || guest.isDestroyed() || !driving.get(guest)?.domainsOn) return;
    driveAllSessions(guest, live, consoleCommands(true));
  });

  function switchDrivingSessions(guest: WebContents, on: boolean): void {
    const live = host.readyDebugger?.(guest);
    if (live) {
      if (guest.isDestroyed()) return;
      if (on) driveAllSessions(guest, live);
      else for (const sessionId of sessionIdsOf(guest)) void switchDriving(guest, live, on, sessionId);
      return;
    }
    if (!on) return;
    const ready = host.guestDebugger?.(guest);
    if (!ready) return;
    // Registered on the attachment itself, so these commands reach Chromium
    // before whatever the driving command sends next.
    void ready.then(
      (cdp) => {
        const record = driving.get(guest);
        if (!record || record.domainsOn !== on || guest.isDestroyed()) return;
        driveAllSessions(guest, cdp);
      },
      () => undefined
    );
  }

  function scheduleLinger(guest: WebContents, held: DriveRecord): void {
    if (held.timer) clearTimeout(held.timer);
    held.timer = setTimeout(() => {
      held.timer = undefined;
      if (held.holds > 0 || !held.domainsOn) return;
      held.domainsOn = false;
      if (!guest.isDestroyed()) switchDrivingSessions(guest, false);
    }, lingerMs);
    held.timer.unref?.();
  }

  /** An agent command is working on `guest` until the returned release. */
  function drive(guest: WebContents): () => void {
    const held = recordFor(guest);
    held.holds += 1;
    held.dropOnRelease = false;
    if (held.timer) clearTimeout(held.timer);
    held.timer = undefined;
    held.webAuthnSuppressed = true;
    if (!guest.isDestroyed()) {
      const live = liveDebuggerFor(guest);
      if (live && held.webAuthnState !== 'ready' && held.webAuthnState !== 'unavailable') {
        void syncWebAuthn(guest, live).catch(() => undefined);
      }
    }
    if (!held.domainsOn) {
      held.domainsOn = true;
      switchDrivingSessions(guest, true);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      held.holds -= 1;
      if (held.holds > 0) return;
      if (held.dropOnRelease) {
        held.dropOnRelease = false;
        if (!held.domainsOn) return;
        held.domainsOn = false;
        if (!guest.isDestroyed()) switchDrivingSessions(guest, false);
        return;
      }
      scheduleLinger(guest, held);
    };
  }

  /** A person took control of `guest`: drop agent WebAuthn suppression
   *  immediately (even while an agent hold/lease is live) and resolve only
   *  once Chromium acknowledges `WebAuthn.disable` (or reject on failure). */
  function stopDriving(guest: WebContents, signal?: AbortSignal): Promise<void> {
    const held = driving.get(guest);
    if (!held) return Promise.resolve();
    if (held.timer) clearTimeout(held.timer);
    held.timer = undefined;
    if (held.holds > 0) {
      held.dropOnRelease = true;
    } else if (held.domainsOn) {
      held.domainsOn = false;
      if (!guest.isDestroyed()) switchDrivingSessions(guest, false);
    }
    held.webAuthnSuppressed = false;
    if (guest.isDestroyed()) {
      resetWebAuthnState(held);
      return Promise.resolve();
    }
    const live = liveDebuggerFor(guest);
    if (!live || !live.isAttached()) {
      if (held.webAuthnState !== 'unavailable') resetWebAuthnState(held);
      return Promise.resolve();
    }
    return syncWebAuthn(guest, live, signal);
  }

  /** Raise the passkey fence of `guest` with no driving domain or linger. */
  function suppressWebAuthn(guest: WebContents): void {
    if (guest.isDestroyed()) return;
    const held = recordFor(guest);
    held.webAuthnSuppressed = true;
    const live = liveDebuggerFor(guest);
    if (live && held.webAuthnState !== 'ready' && held.webAuthnState !== 'unavailable') {
      void syncWebAuthn(guest, live).catch(() => undefined);
    }
  }

  /** Whether the page counts as the focused one. Past the fence: a page whose
   *  command is stuck rests too. One with no debugger gets it as that attaches. */
  function emulateFocus(guest: WebContents, on: boolean): void {
    if (on) unfocused.delete(guest);
    else unfocused.add(guest);
    const returned = () => {
      if (!unfocused.has(guest)) setPageRest(guest, undefined);
    };
    const live = liveDebuggerFor(guest);
    if (!live?.isAttached()) {
      returned();
      return;
    }
    void dispatchCdp(guest, live, 'Emulation.setFocusEmulationEnabled', { enabled: on }).then(returned, returned);
  }

  /** A popup opened by an agent-owned page inherits agent WebAuthn suppression
   *  before its debugger attaches, without forcing an about:blank load or
   *  attaching a linger timer. */
  function inheritDrive(opener: WebContents, child: WebContents): void {
    if (driving.get(opener)?.webAuthnSuppressed) suppressWebAuthn(child);
  }

  function isWebAuthnSuppressed(guest: WebContents): boolean {
    const held = driving.get(guest);
    if (!held || guest.isDestroyed() || held.webAuthnState === 'unavailable') return false;
    return held.webAuthnSuppressed || held.webAuthnState !== 'off';
  }

  function isWebAuthnPending(guest: WebContents): boolean {
    const held = driving.get(guest);
    if (!held || guest.isDestroyed()) return false;
    return held.webAuthnSuppressed && held.webAuthnState !== 'ready' && held.webAuthnState !== 'unavailable';
  }

  async function waitForWebAuthn(guest: WebContents, signal?: AbortSignal): Promise<void> {
    const held = driving.get(guest);
    if (!held || guest.isDestroyed()) return;
    signal?.throwIfAborted();
    const sync = held.webAuthnSync;
    if (!signal) {
      await sync;
    } else {
      await new Promise<void>((resolve, reject) => {
        const onAbort = () => reject(signal.reason ?? new Error('Aborted'));
        signal.addEventListener('abort', onAbort, { once: true });
        sync.then(
          () => {
            signal.removeEventListener('abort', onAbort);
            resolve();
          },
          (error) => {
            signal.removeEventListener('abort', onAbort);
            reject(error);
          }
        );
      });
    }
    if (guest.isDestroyed()) return;
    const live = liveDebuggerFor(guest);
    if (!live || !live.isAttached()) return;
    if (held.webAuthnSuppressed && held.webAuthnState !== 'ready' && held.webAuthnState !== 'unavailable') {
      throw new Error('WebAuthn suppression is not acknowledged on this page');
    }
    if (!held.webAuthnSuppressed && held.webAuthnState !== 'off' && held.webAuthnState !== 'unavailable') {
      throw new Error('WebAuthn suppression removal is not acknowledged on this page');
    }
  }

  /** Chromium pauses exactly what these patterns name. The dialog bridge is
   *  always one of them; interception contributes the rest. */
  function fetchPatternsFor(guest: WebContents) {
    return [
      { urlPattern: DIALOG_BRIDGE_PATTERN, requestStage: 'Request' as const },
      { urlPattern: PERMISSION_STATE_PATTERN, requestStage: 'Request' as const },
      ...interceptFetchPatterns(guest),
    ];
  }

  /** A rule change has to reach every attached session, not just the root one:
   *  an out-of-process frame runs its own Fetch domain and would otherwise keep
   *  answering from the network while the page above it is intercepted. */
  async function applyFetchPatterns(guest: WebContents, cdp: Electron.Debugger, signal?: AbortSignal): Promise<void> {
    const patterns = fetchPatternsFor(guest);
    for (const sessionId of sessionIdsOf(guest)) {
      await sendCdp(guest, cdp, 'Fetch.enable', { patterns }, CDP_REQUEST_TIMEOUT_MS, signal, sessionId).catch(
        () => undefined
      );
    }
  }

  async function initializeTargetSession(
    guest: WebContents,
    cdp: Electron.Debugger,
    signal: AbortSignal,
    sessionId?: string
  ): Promise<void> {
    const send = (method: string, params: Record<string, unknown> = {}) =>
      sendCdp(guest, cdp, method, params, CDP_REQUEST_TIMEOUT_MS, signal, sessionId);
    const newDocumentScript = (source: string) =>
      send('Page.addScriptToEvaluateOnNewDocument', { source, runImmediately: true });
    // A new root debugger attachment starts with Chromium's WebAuthn virtual environment off.
    if (!sessionId) {
      const existing = driving.get(guest);
      if (existing) {
        resetWebAuthnState(existing);
        existing.webAuthnInitAttempt = undefined;
      }
    }
    const startWebAuthn = () => {
      const existing = driving.get(guest);
      if (existing) existing.webAuthnInitAttempt = cdp;
      return syncWebAuthn(guest, cdp, signal);
    };
    const needWebAuthnFence = !sessionId && Boolean(driving.get(guest)?.webAuthnSuppressed);
    const earlyWebAuthn = needWebAuthnFence ? startWebAuthn() : null;
    earlyWebAuthn?.catch(() => undefined);
    const initialFetchPatterns = needWebAuthnFence
      ? [{ urlPattern: '*', resourceType: 'Document', requestStage: 'Request' as const }, ...fetchPatternsFor(guest)]
      : fetchPatternsFor(guest);
    // Dialog interception is the startup safety boundary. Do not make
    // first navigation wait for anything else. A frame removed meanwhile ends
    // its commands (cdp-execution endSession); that is not a failure.
    const ended = () => (sessionId ? !state.for(guest).cdpSessions.has(sessionId) : false);
    const focused = !unfocused.has(guest);
    const boundary = Promise.all([
      send('Page.enable'),
      // Pages live in hidden windows that never hold the OS focus; the pane
      // shows them as the focused page a person is using.
      ...(!sessionId ? [send('Emulation.setFocusEmulationEnabled', { enabled: focused })] : []),
      newDocumentScript(DIALOG_BRIDGE_SCRIPT),
      newDocumentScript(CHROME_LIKENESS_SCRIPT),
      // Child frames run their own realm, so a guard installed only on the root
      // leaves an iframe free to do what the policy refuses.
      ...(host.pageGuardScripts?.() || []).map(newDocumentScript),
      send('Fetch.enable', { patterns: initialFetchPatterns }),
    ]);
    try {
      await boundary;
    } catch (error) {
      if (ended()) return;
      throw error;
    }
    signal.throwIfAborted();
    if (ended()) return;
    if (!sessionId && focused === unfocused.has(guest)) emulateFocus(guest, !focused);
    if (!sessionId && earlyWebAuthn) {
      await earlyWebAuthn;
      if (!guest.isDestroyed() && cdp.isAttached() && !signal.aborted) {
        void send('Fetch.enable', { patterns: fetchPatternsFor(guest) }).catch(() => undefined);
      }
    }
    const afterBoundary = driving.get(guest);
    if (!sessionId && afterBoundary?.webAuthnSuppressed && !earlyWebAuthn) {
      await startWebAuthn();
    } else if (
      !sessionId &&
      afterBoundary &&
      !afterBoundary.webAuthnSuppressed &&
      afterBoundary.webAuthnState !== 'off' &&
      afterBoundary.webAuthnState !== 'unavailable'
    ) {
      await syncWebAuthn(guest, cdp, signal);
    }
    // A frame attached (or a debugger re-attached) while an agent drives the
    // page is driven with it.
    if (driving.get(guest)?.domainsOn) {
      void switchDriving(guest, cdp, true, sessionId, signal);
    }
    void Promise.allSettled([
      // Chromium keeps response bodies for getResponseBody, by default up to
      // 100 MB per page; a report reads one body's first characters.
      send('Network.enable', {
        maxTotalBufferSize: NETWORK_BODY_BUFFER_BYTES,
        maxResourceBufferSize: NETWORK_RESOURCE_BUFFER_BYTES,
      }),
      // A native file picker would block the window; Chromium reports it as
      // an event instead and `upload` answers it with approved paths.
      send('Page.setInterceptFileChooserDialog', { enabled: true }),
      // Mitigate the observed TargetHandler::AutoAttach native crash by not
      // recursively registering auto-attach on child sessions. Flatten only
      // changes session routing; nested OOPIF coverage is not guaranteed.
      ...(!sessionId
        ? [send('Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: false, flatten: true })]
        : []),
    ]);
  }

  return {
    applyFetchPatterns,
    initializeTargetSession,
    muteConsole,
    emulateFocus,
    drive,
    stopDriving,
    suppressWebAuthn,
    inheritDrive,
    waitForWebAuthn,
    isWebAuthnSuppressed,
    isWebAuthnPending,
  };
}

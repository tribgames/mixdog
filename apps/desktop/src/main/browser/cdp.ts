import type { WebContents } from 'electron';

import { bounded } from './cdp-bounded';
import { createBrowserCdpCalls, type BrowserCdpCallOptions } from './cdp-calls';
import { createGuestDebuggerAttachment } from './cdp-debugger-attach';
import { createBrowserCdpEventRouter, type EngineEventSink } from './cdp-event-router';
import { createBrowserCdpExecution } from './cdp-execution';
import { createBrowserCdpSessionInit } from './cdp-session-init';
import { CDP_REQUEST_TIMEOUT_MS } from './host-types';
import type { BrowserGuestStateStore } from './host-state';
import type { BrowserFetchPattern, BrowserInterceptRule } from './intercept';
import type { UserWaitClock } from './user-wait';

export type { BrowserCdpCallOptions } from './cdp-calls';

interface BrowserGuestCdpHost {
  state: BrowserGuestStateStore;
  /** Extra Fetch patterns interception wants paused on this guest. */
  interceptFetchPatterns(guest: WebContents): BrowserFetchPattern[];
  matchInterceptRule(guest: WebContents, url: string, resourceType: string): BrowserInterceptRule | undefined;
  /** Whether a person refused `origin` a permission (by engine name). */
  permissionRefused?(origin: string, name: string): boolean;
  /** Policy-driven guards installed into every document and child frame,
   *  alongside the dialog bridge. Empty unless an operator restricts the page. */
  pageGuardScripts?(): string[];
  /** Where the engine lane takes the page's events while the core drives the browser through it. */
  engine?: EngineEventSink;
  /** Gives a page woken for a command its window at once (page-window). */
  needsWindow?(guest: WebContents): void;
  /** How long driving domains outlive the last agent command (tests). */
  lingerMs?: number;
}

/** The narrow CDP surface a page service depends on; tests fake this shape. */
export type BrowserCdpPort = Pick<
  BrowserGuestCdp,
  'call' | 'sendCdp' | 'sendCdpInput' | 'guestDebugger' | 'releaseObject'
>;

export interface BrowserGuestCdp {
  /** Do not reuse a page while a cancelled dispatch is still executing. */
  waitForIdle(guest: WebContents, signal?: AbortSignal): Promise<void>;
  /** Settles when the screenshots of the page in flight ended; undefined while there is none. */
  capturing(guest: WebContents): Promise<void> | undefined;
  /** Race a promise against a timeout and the caller's cancellation; the
   *  timeout stands still while `userWait` has a wait open (cdp-bounded.ts). */
  bounded<T>(
    promise: Promise<T>,
    timeoutMs: number,
    label: string,
    signal?: AbortSignal,
    onTimeout?: () => void,
    userWait?: UserWaitClock
  ): Promise<T>;
  sendCdp<T>(
    guest: WebContents,
    cdp: Electron.Debugger,
    method: string,
    params?: Record<string, unknown>,
    timeoutMs?: number,
    signal?: AbortSignal,
    sessionId?: string,
    beforeDispatch?: () => void
  ): Promise<T>;
  /** One command against a guest: resolves the attached debugger and applies
   *  the default request timeout. Page services reach CDP through this. */
  call<T>(
    guest: WebContents,
    method: string,
    params?: Record<string, unknown>,
    signal?: AbortSignal,
    options?: BrowserCdpCallOptions
  ): Promise<T>;
  /** Input commands can remain pending while a JavaScript dialog blocks its
   *  event handler. Return control as soon as the dialog event arrives so the
   *  caller can issue handle_dialog instead of waiting for the CDP timeout. */
  sendCdpInput(
    guest: WebContents,
    cdp: Electron.Debugger,
    method: string,
    params: Record<string, unknown>,
    signal?: AbortSignal,
    sessionId?: string,
    beforeDispatch?: () => void
  ): Promise<'completed' | 'dialog'>;
  evaluate<T>(guest: WebContents, expression: string, signal?: AbortSignal, timeoutMs?: number): Promise<T>;
  /** The attached debugger for a guest, initialised once per document. */
  guestDebugger(guest: WebContents, answeringDialog?: boolean): Promise<Electron.Debugger>;
  /** Best-effort release of a remote object: fire-and-forget, with no
   *  deadline and no page fence, so a slow release never holds the page. */
  releaseObject(guest: WebContents, objectId: string, sessionId?: string): void;
  /** Attach a page window.open created without blanking the navigation its
   *  opener started, so its first document already has the dialog bridge. */
  attachOpenedPage(guest: WebContents): Promise<Electron.Debugger>;
  waitForInitialDocument(guest: WebContents): Promise<void>;
  /** Push the current Fetch patterns to the root and every child session. */
  applyFetchPatterns(guest: WebContents, signal?: AbortSignal): Promise<void>;
  /** An agent command works on the page until the returned release: the
   *  domains only that work needs are up meanwhile (see cdp-session-init). */
  drive(guest: WebContents): () => void;
  /** Whether the page counts as the focused one, which also keeps it drawing. */
  emulateFocus(guest: WebContents, on: boolean): void;
  /** A person took control of the page: drop agent WebAuthn suppression
   *  immediately (even while an agent hold/lease is active) and resolve only
   *  once Chromium acknowledges WebAuthn.disable (or reject on failure). */
  stopDriving(guest: WebContents, signal?: AbortSignal): Promise<void>;
  /** The person is done with the page: agent WebAuthn suppression is on again,
   *  with no driving domain, until they next take control. */
  suppressWebAuthn(guest: WebContents): void;
  /** Carry active agent suppression onto a popup opened by an agent-owned page
   *  before the popup's debugger attaches. */
  inheritDrive(opener: WebContents, child: WebContents): void;
  /** Resolves once the current WebAuthn transition on `guest` is acknowledged,
   *  or rejects if suppression/removal failed. */
  waitForWebAuthn(guest: WebContents, signal?: AbortSignal): Promise<void>;
  /** True while `guest` still has active or unremoved WebAuthn suppression. */
  isWebAuthnSuppressed(guest: WebContents): boolean;
  /** Drop the debugger for a guest whose bridge is going away. */
  detach(guest: WebContents): Promise<void>;
}

export function createBrowserGuestCdp(host: BrowserGuestCdpHost): BrowserGuestCdp {
  const { state } = host;
  const { sendCdp, waitForIdle, endSession, dispatch, capturing } = createBrowserCdpExecution({
    bounded,
    diagnostic: (guest, message) => state.for(guest).console.recordInternal(message),
    awaitingDialog: (guest) => Boolean(state.peek(guest)?.pendingDialog),
    // The event router and debugger detach drop a session from this map
    // before anything else reacts to its end.
    sessionEnded: (guest, sessionId) => !state.peek(guest)?.cdpSessions.has(sessionId),
    needsWindow: host.needsWindow,
  });
  const sendBrowserCdp = <T>(
    guest: WebContents,
    cdp: Electron.Debugger,
    method: string,
    params: Record<string, unknown> = {},
    timeoutMs = CDP_REQUEST_TIMEOUT_MS,
    signal?: AbortSignal
  ): Promise<T> => {
    signal?.throwIfAborted();
    return bounded(dispatch<T>(guest, cdp, method, params), timeoutMs, `CDP ${method}`, signal);
  };
  const sessions = createBrowserCdpSessionInit(
    {
      ...host,
      guestDebugger: (guest) => attachment.guestDebugger(guest),
      readyDebugger: (guest) => attachment.readyDebugger(guest),
      attachedDebugger: (guest) => attachment.attachedDebugger(guest),
      sendBrowserCdp,
      dispatchCdp: dispatch,
    },
    sendCdp
  );
  // The attachment routes messages through the router, and the router reads
  // the attachment's lifetimes; messages only arrive once both exist.
  const attachment = createGuestDebuggerAttachment({
    state,
    onCdpEvent: (guest, cdp, name, params, sessionId) => onCdpEvent(guest, cdp, name, params, sessionId),
    initializeTargetSession: sessions.initializeTargetSession,
  });
  const onCdpEvent = createBrowserCdpEventRouter({
    state,
    sendCdp,
    targetDetached: endSession,
    matchInterceptRule: host.matchInterceptRule,
    permissionRefused: host.permissionRefused,
    isWebAuthnPending: sessions.isWebAuthnPending,
    waitForWebAuthn: sessions.waitForWebAuthn,
    initializeTargetSession: sessions.initializeTargetSession,
    lifetimeSignal: attachment.lifetimeSignal,
    engine: host.engine,
    consoleFlooded: sessions.muteConsole,
  });
  async function guestDebugger(guest: WebContents, answeringDialog = false): Promise<Electron.Debugger> {
    const cdp = await attachment.guestDebugger(guest, answeringDialog);
    if (!answeringDialog) await sessions.waitForWebAuthn(guest);
    return cdp;
  }
  const calls = createBrowserCdpCalls({ state, sendCdp, guestDebugger });

  async function applyFetchPatterns(guest: WebContents, signal?: AbortSignal): Promise<void> {
    await sessions.applyFetchPatterns(guest, await attachment.guestDebugger(guest), signal);
  }

  function releaseObject(guest: WebContents, objectId: string, sessionId?: string): void {
    // The object went with the debugger it was read through.
    const cdp = attachment.attachedDebugger(guest);
    if (cdp) void dispatch(guest, cdp, 'Runtime.releaseObject', { objectId }, sessionId).catch(() => undefined);
  }

  return {
    bounded,
    waitForIdle,
    capturing,
    sendCdp,
    call: calls.call,
    sendCdpInput: calls.sendCdpInput,
    evaluate: calls.evaluate,
    guestDebugger,
    releaseObject,
    attachOpenedPage: attachment.attachOpenedPage,
    waitForInitialDocument: attachment.waitForInitialDocument,
    applyFetchPatterns,
    drive: sessions.drive,
    emulateFocus: sessions.emulateFocus,
    stopDriving: sessions.stopDriving,
    suppressWebAuthn: sessions.suppressWebAuthn,
    inheritDrive: sessions.inheritDrive,
    waitForWebAuthn: sessions.waitForWebAuthn,
    isWebAuthnSuppressed: sessions.isWebAuthnSuppressed,
    detach: attachment.detach,
  };
}

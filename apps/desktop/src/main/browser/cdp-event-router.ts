import type { WebContents } from 'electron';

import { boundedConsoleCall } from './console-format';
import {
  onConsoleApiCalled,
  onExceptionThrown,
  onExecutionContextCreated,
  onExecutionContextDestroyed,
  onExecutionContextsCleared,
  onLoadingFailed,
  onLogEntryAdded,
} from './cdp-events-console';
import { onRequestPaused, type RequestPauseHost } from './cdp-events-fetch';
import { onAttachedToTarget, type TargetAttachHost } from './cdp-events-target';
import { parseDialogBridgeNotice } from './dialog-bridge';
import type { BrowserGuestStateStore } from './host-state';
import { reportPageFault } from './page-fault-diagnostics';
import { recordWindowOpen } from './popup-focus';
import { redactBrowserText } from './redaction';
import { isBrowserComponentAddress } from './request-scheme';

type CdpParams = Record<string, unknown>;
type GuestRecord = ReturnType<BrowserGuestStateStore['for']>;

/** Where the engine lane takes the page's events: with the core driving the
 *  browser, the events it reads are forwarded to it instead of being recorded
 *  in the host's own ledgers. */
export interface EngineEventSink {
  /** The core drives the browser through the engine lane. */
  active(): boolean;
  /** Queues one event of the page for the core, in arrival order. */
  forward(guest: WebContents, method: string, params: CdpParams, sessionId: string | undefined): void;
  /** Whether the engine lane carries this CDP event at all. */
  carries(method: string): boolean;
}

interface BrowserCdpEventRouterHost extends RequestPauseHost, TargetAttachHost {
  /** A child target's session ended; commands still in flight on it settle. */
  targetDetached(guest: WebContents, sessionId: string): void;
  /** Present when the engine lane exists; used only while it is active. */
  engine?: EngineEventSink;
  /** The page's document flooded its console and is no longer heard. */
  consoleFlooded?(guest: WebContents): void;
}

interface EventContext {
  guest: WebContents;
  cdp: Electron.Debugger;
  params: CdpParams;
  sessionId: string | undefined;
  diagnostics: GuestRecord;
}
type Route = (context: EventContext) => void;
type LedgerRoute = (network: GuestRecord['network'], params: CdpParams, sessionId: string | undefined) => void;

/** Network events that only feed the guest's request ledger. */
const NETWORK_LEDGER_ROUTES: Record<string, LedgerRoute> = {
  'Network.requestWillBeSent': (network, params, sessionId) => network.requestWillBeSent(params, sessionId),
  'Network.requestWillBeSentExtraInfo': (network, params, sessionId) =>
    network.requestWillBeSentExtraInfo(params, sessionId),
  'Network.responseReceived': (network, params, sessionId) => network.responseReceived(params, sessionId),
  'Network.loadingFinished': (network, params, sessionId) => network.loadingFinished(params, sessionId),
  'Network.webSocketCreated': (network, params, sessionId) => network.webSocketCreated(params, sessionId),
  'Network.webSocketWillSendHandshakeRequest': (network, params, sessionId) =>
    network.webSocketWillSendHandshakeRequest(params, sessionId),
  'Network.webSocketHandshakeResponseReceived': (network, params, sessionId) =>
    network.webSocketHandshakeResponse(params, sessionId),
  'Network.webSocketFrameSent': (network, params, sessionId) => network.webSocketFrame(params, 'sent', sessionId),
  'Network.webSocketFrameReceived': (network, params, sessionId) =>
    network.webSocketFrame(params, 'received', sessionId),
  'Network.webSocketClosed': (network, params, sessionId) => network.webSocketClosed(params, sessionId),
  'Network.webSocketFrameError': (network, params, sessionId) =>
    network.loadingFailed(
      {
        requestId: params.requestId,
        errorText: params.errorMessage || 'WebSocket frame error',
      },
      sessionId
    ),
};

/** False for a console or log entry a re-enabled domain replays although
 *  it was recorded already; otherwise records it as the newest one seen. */
function freshEntry(diagnostics: GuestRecord, key: string, timestamp: unknown): boolean {
  if (typeof timestamp !== 'number') return true;
  const { seen, floor } = diagnostics.consoleReplay;
  const replayedUpTo = floor.get(key);
  if (replayedUpTo !== undefined && timestamp <= replayedUpTo) return false;
  if (timestamp > (seen.get(key) ?? Number.NEGATIVE_INFINITY)) seen.set(key, timestamp);
  return true;
}

/** Console calls a document may make within one window before its console is
 *  cut off: well past what a reader can use, since the ledger keeps 200. */
const CONSOLE_FLOOD_LIMIT = 500;
const CONSOLE_FLOOD_WINDOW_MS = 1_000;

/** The page error the console and the snapshot's new errors show once a document trips. */
const CONSOLE_FLOOD_NOTICE = `console flood: this page made over ${CONSOLE_FLOOD_LIMIT} console calls within ${CONSOLE_FLOOD_WINDOW_MS} ms; its console messages, exceptions and dialog notices are paused until it navigates`;

/** Counts one console call of the document, made at the page's `timestamp`
 *  (its own clock, so a main busy with the calls cannot slow the count); false once it has flooded. */
function consoleAdmitted(diagnostics: GuestRecord, timestamp: unknown): boolean {
  const flood = diagnostics.consoleFlood;
  const now = typeof timestamp === 'number' ? timestamp : Date.now();
  if (now - flood.windowStart >= CONSOLE_FLOOD_WINDOW_MS) {
    flood.windowStart = now;
    flood.count = 0;
  }
  if (++flood.count <= CONSOLE_FLOOD_LIMIT) return true;
  flood.tripped = true;
  return false;
}

export function createBrowserCdpEventRouter(host: BrowserCdpEventRouterHost) {
  const { state } = host;
  const endChildSession = (guest: WebContents, ended: string) => {
    state.endTargetSession(guest, ended);
    host.targetDetached(guest, ended);
  };
  /** A dropped call asks again for the mute until it was sent. */
  const admitted = (
    guest: WebContents,
    diagnostics: GuestRecord,
    timestamp: unknown,
    engine?: EngineEventSink
  ): boolean => {
    const tripping = !diagnostics.consoleFlood.tripped;
    if (tripping && consoleAdmitted(diagnostics, timestamp)) return true;
    if (tripping) {
      // Recorded as the page's error, so it reaches the snapshot's new errors in either lane.
      const notice = { entry: { level: 'error', text: CONSOLE_FLOOD_NOTICE } };
      if (engine) engine.forward(guest, 'Log.entryAdded', notice, undefined);
      else onLogEntryAdded(state, guest, notice);
    }
    host.consoleFlooded?.(guest);
    return false;
  };
  const noteDismissedDialog = (
    guest: WebContents,
    dismissed: NonNullable<ReturnType<typeof parseDialogBridgeNotice>>
  ) => state.noteDismissedDialog(guest, { ...dismissed, message: redactBrowserText(dismissed.message) }, 'unreachable');
  // Only the page's own session crashing is a page crash. A child target
  // (ad iframe, worker) that dies leaves the page alive: its session ends and
  // the page keeps its state.
  const targetCrashed: Route = ({ guest, sessionId, diagnostics }) => {
    if (!sessionId) {
      reportPageFault(guest, { source: 'inspector', scope: 'root', reason: 'page target crashed' });
      state.markCrashed(guest, 'page target crashed');
      return;
    }
    const childType = diagnostics.cdpSessions.get(sessionId)?.type;
    reportPageFault(guest, {
      source: 'inspector',
      scope: 'child',
      ...(childType ? { childType } : {}),
      reason: 'child target crashed',
    });
    diagnostics.console.recordInternal(`CDP child target crashed (${childType ?? 'unknown'}); page unaffected`);
    endChildSession(guest, sessionId);
  };
  const routes: Record<string, Route> = {
    'Target.attachedToTarget': ({ guest, cdp, params, sessionId }) =>
      onAttachedToTarget(host, guest, cdp, params, sessionId),
    'Target.detachedFromTarget': ({ guest, params, sessionId }) =>
      endChildSession(guest, String(params.sessionId || sessionId || '')),
    'Fetch.requestPaused': ({ guest, cdp, params, sessionId }) => onRequestPaused(host, guest, cdp, params, sessionId),
    // The page answered a press-and-move with its own HTML5 drag, so
    // Chromium hands the payload over rather than running the drag. The
    // input driver picks it up and finishes the gesture as a drop.
    'Input.dragIntercepted': ({ diagnostics, params }) => {
      const data = (params.data ?? undefined) as typeof diagnostics.interceptedDrag;
      diagnostics.interceptedDrag = data;
      // The gesture that armed interception is waiting on this exact event.
      if (data) diagnostics.notifyInterceptedDrag?.(data);
    },
    // Sent before Electron asks for the window; decides whether it comes forward.
    'Page.windowOpen': ({ diagnostics, params }) => recordWindowOpen(diagnostics, params),
    'Page.javascriptDialogOpening': ({ guest, diagnostics, params, sessionId }) => {
      diagnostics.pendingDialog = {
        type: String(params.type || 'dialog'),
        message: redactBrowserText(params.message || ''),
        defaultPrompt: redactBrowserText(params.defaultPrompt || ''),
        openedAt: Date.now(),
        sessionId,
      };
      state.changed(guest, 'dialog');
    },
    // Only the native dialog of the closing session: a bridged one is
    // answered through its held request, never by this event.
    'Page.javascriptDialogClosed': ({ guest, sessionId }) => state.nativeDialogClosed(guest, sessionId),
    'Page.fileChooserOpened': ({ guest, diagnostics, params, sessionId }) => {
      const backendNodeId = Number(params.backendNodeId);
      diagnostics.pendingFileChooser = {
        mode: String(params.mode || 'selectSingle'),
        backendNodeId: Number.isFinite(backendNodeId) && backendNodeId > 0 ? backendNodeId : undefined,
        frameId: String(params.frameId || '') || undefined,
        sessionId,
        openedAt: Date.now(),
      };
      state.changed(guest, 'chooser');
    },
    'Runtime.executionContextCreated': ({ guest, params, sessionId }) =>
      onExecutionContextCreated(state, guest, params, sessionId),
    'Runtime.executionContextDestroyed': ({ guest, params, sessionId }) =>
      onExecutionContextDestroyed(state, guest, params, sessionId),
    'Runtime.executionContextsCleared': ({ guest, sessionId }) => onExecutionContextsCleared(state, guest, sessionId),
    'Runtime.exceptionThrown': ({ guest, params, sessionId, diagnostics }) => {
      if (freshEntry(diagnostics, `${sessionId ?? ''}|runtime`, params.timestamp)) {
        onExceptionThrown(state, guest, params, sessionId);
      }
    },
    // The bridge reports a dialog that never reached the host through the
    // console; that call is the host's notice, not something the page logged.
    'Runtime.consoleAPICalled': ({ guest, params, sessionId, diagnostics }) => {
      if (!freshEntry(diagnostics, `${sessionId ?? ''}|runtime`, params.timestamp)) return;
      const dismissed = parseDialogBridgeNotice(params);
      if (dismissed) noteDismissedDialog(guest, dismissed);
      else if (admitted(guest, diagnostics, params.timestamp)) onConsoleApiCalled(state, guest, params, sessionId);
    },
    'Log.entryAdded': ({ guest, params, sessionId, diagnostics }) => {
      const entry = params.entry as { timestamp?: unknown } | undefined;
      if (freshEntry(diagnostics, `${sessionId ?? ''}|log`, entry?.timestamp)) onLogEntryAdded(state, guest, params);
    },
    'Network.loadingFailed': ({ guest, params, sessionId }) => onLoadingFailed(state, guest, params, sessionId),
    'Tracing.dataCollected': ({ diagnostics, params }) => {
      diagnostics.performanceTrace?.trace.add(params.value);
    },
    'Tracing.tracingComplete': ({ diagnostics }) => {
      diagnostics.performanceTrace?.resolveComplete();
    },
    // Target.targetCrashed is not routed: it is browser-level and only sent
    // for discovered targets, and nothing here enables Target.setDiscoverTargets.
    'Inspector.targetCrashed': targetCrashed,
  };

  function routeToEngine(
    engine: EngineEventSink,
    guest: WebContents,
    cdp: Electron.Debugger,
    name: string,
    params: CdpParams,
    sessionId: string | undefined,
    diagnostics: GuestRecord
  ): boolean {
    if (name.startsWith('Network.')) {
      diagnostics.requestTypes.follow(name, params, sessionId);
      if (engine.carries(name)) engine.forward(guest, name, params, sessionId);
      return true;
    }
    const component = (contextId: unknown) =>
      diagnostics.browserComponentContexts.has(`${sessionId ?? ''}:${String(contextId)}`);
    switch (name) {
      case 'Runtime.consoleAPICalled': {
        if (!freshEntry(diagnostics, `${sessionId ?? ''}|runtime`, params.timestamp)) return true;
        const dismissed = parseDialogBridgeNotice(params);
        if (dismissed) noteDismissedDialog(guest, dismissed);
        else if (!component(params.executionContextId) && admitted(guest, diagnostics, params.timestamp, engine)) {
          engine.forward(
            guest,
            name,
            boundedConsoleCall(params, (text) => state.redactText(guest, text)),
            sessionId
          );
        }
        return true;
      }
      case 'Runtime.exceptionThrown': {
        if (!freshEntry(diagnostics, `${sessionId ?? ''}|runtime`, params.timestamp)) return true;
        const detail = params.exceptionDetails as { executionContextId?: unknown } | undefined;
        if (!component(detail?.executionContextId)) engine.forward(guest, name, params, sessionId);
        return true;
      }
      case 'Log.entryAdded': {
        const entry = params.entry as { timestamp?: unknown; url?: unknown } | undefined;
        if (!freshEntry(diagnostics, `${sessionId ?? ''}|log`, entry?.timestamp)) return true;
        if (!isBrowserComponentAddress(entry?.url)) engine.forward(guest, name, params, sessionId);
        return true;
      }
      case 'Runtime.executionContextCreated':
      case 'Runtime.executionContextDestroyed':
      case 'Runtime.executionContextsCleared':
      case 'Page.javascriptDialogOpening':
      case 'Page.javascriptDialogClosed':
      case 'Page.fileChooserOpened':
        routes[name]?.({ guest, cdp, params, sessionId, diagnostics });
        engine.forward(guest, name, params, sessionId);
        return true;
      default:
        return false;
    }
  }

  /** Route one CDP event into the guest's state record. */
  return function onCdpEvent(
    guest: WebContents,
    cdp: Electron.Debugger,
    name: string,
    params: CdpParams,
    sessionId: string | undefined
  ): void {
    const diagnostics = state.for(guest);
    const engine = host.engine?.active() ? host.engine : undefined;
    if (engine && routeToEngine(engine, guest, cdp, name, params, sessionId, diagnostics)) return;
    const ledgerRoute = NETWORK_LEDGER_ROUTES[name];
    if (ledgerRoute) {
      ledgerRoute(diagnostics.network, params, sessionId);
      return;
    }
    routes[name]?.({ guest, cdp, params, sessionId, diagnostics });
  };
}

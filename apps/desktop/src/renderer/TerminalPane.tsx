// Dock terminal view: mounts xterm while a pane shows the terminal and
// releases xterm, its addons, write pump and DOM on unmount while keeping
// the core PTY alive; reopening restores output from the core's PTY replay.
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import { beginBootSurface, reportBootSurfaceStage } from './boot-metrics';
import { reportRendererFailure } from './RendererRecovery';
import { errorMessageText, errorSummary } from './ErrorNotice';
import { TerminalLocalEcho } from './terminal-local-echo';
import { discardUnopenedView } from './terminal-view-discard';
import { TerminalImeGuard } from './terminal-ime-guard';
import { attachTerminalClipboardKeys } from './terminal-clipboard-keys';
import { blinkTerminalCursor } from './terminal-cursor-blink';
import { copyTextToClipboard } from './text-format';
import { redrawCanvasForLift } from './drag-lift';
import { TerminalWritePump } from './terminal-write-pump';
import { trackReplay, viewPaintsAtOnce } from './terminal-replay-state';
import { createTerminalConnectGate, type TerminalConnectMode } from './terminal-connect-gate';
import { attachTerminalOutput, detachTerminalOutput } from './terminal-output-subscription';
import { applyTerminalActivity, StableTerminalFitScheduler } from './terminal-fit';
import { followTerminalEnd } from './terminal-follow-end';
import {
  droppedLocalPaths,
  localPathDropState,
  onWindowDragExit,
  terminalPathText,
  type FileDropState,
} from './file-drag';
import { isRemoteHostRenderer } from './remote-ui-projection';
import {
  consumeTerminalFocus,
  onTerminalCommandRequested,
  registerActiveTerminalFocus,
} from './terminal-command-request';
import { terminalReplayGrids } from '../shared/terminal-protocol';
import {
  CONNECTION_REATTACHED_EVENT,
  connectionLinkView,
  isConnectionDown,
  useConnectionLink,
} from './connection-link-store';
import { t } from './i18n';
import { isMobileRemoteSurface, useMobileRemoteSurface } from './mobile-surface';
import { isStoredViewShown } from './remote-connection-state';
import { TerminalKeyBar } from './TerminalKeyBar';
import {
  applyTerminalModifiers,
  forgetTerminalModifiers,
  terminalBarSequence,
  terminalModifiers,
  type TerminalBarKey,
} from './terminal-key-bar';
import {
  applyEnsuredSizeOwner,
  applySizeOwner,
  sendSizeOwnerHeartbeat,
  sendSizeOwnerRelease,
} from './terminal-size-owner';
import { emptyStateHost } from './empty-state-host';
import { getTerminalScrollback, subscribeTerminalScrollback } from './terminal-scrollback-preference';
import { isTerminalFindChord, TerminalFindBar, type TerminalSearch } from './TerminalFindBar';
import { type TerminalLink, terminalLinksIn, terminalPathsOpenable } from './terminal-links';
import { openTerminalLink, terminalLineCells, terminalLinkMenu } from './terminal-link-menu';
import {
  clearTerminalViewState,
  currentTerminalViewState,
  readTerminalViewState,
  type TerminalViewState,
  terminalViewStateChanged,
  writeTerminalViewState,
} from './terminal-view-state';
import {
  placeTerminalCarry,
  readTerminalCarry,
  setTerminalCarry,
  takeTerminalCarry,
  type TerminalCarry,
  waitingTerminalCarry,
} from './terminal-carry';
import { followConptyResize } from './terminal-conpty-resize';
import { type TerminalScreenState, trackTerminalScreen } from './terminal-snapshot';
import type { createTerminalApi } from './core-direct/api-terminal';
import { ScmContextMenu, pointerMenuPoint, type ScmContextMenuState } from './ScmContextMenu';

const IS_LINUX =
  typeof navigator !== 'undefined' && /Linux/.test(navigator.userAgent) && !/Android/.test(navigator.userAgent);
const IS_MAC = typeof navigator !== 'undefined' && /Mac/i.test(navigator.platform);

/** Quiet period before a layout change re-fits and resizes the PTY. */
const FIT_DEBOUNCE_MS = 50;
/** A phone re-claims the PTY size this often; the host's lease is 30s. */
const SIZE_OWNER_HEARTBEAT_MS = 10_000;

type TerminalView = {
  id: string | null;
  /** Authoritative terminal-feed snapshot generation last rendered into `term`. */
  feedGen: number | null;
  /** Profile id the live PTY was ensured with; a strip change respawns it. */
  shell?: string;
  term: Terminal;
  fit: FitAddon;
  search: SearchAddon;
  webgl: WebglAddon | null;
  /** The context `webgl` draws in, which the addon leaves to the garbage collector. */
  webglContext: WebGL2RenderingContext | null;
  webglContextLoss: { dispose(): void } | null;
  webglUnavailable: boolean;
  writer: TerminalWritePump;
  /** Predictive local echo over the relay; null on the local desktop, where
   *  the PTY echo is effectively instant. */
  localEcho: TerminalLocalEcho | null;
  unsubscribeOutput?: (() => void) | null;
  /** Grid a phone owns for this PTY; this view follows it instead of fitting. */
  followSize: { cols: number; rows: number } | null;
  /** Re-fits the mounted pane after the phone gives the size back or the renderer changes. */
  refit: (() => void) | null;
  /** Typed-input path (modifiers, local echo, PTY write) for bar keys. */
  sendInput: ((data: string) => void) | null;
  /** A prewarm's attach in flight (prewarmTerminal). */
  warming: Promise<boolean> | null;
  /** Prewarmed for a pane about to open: its parked mount takes the GPU
   *  renderer the open would, so the opening frame keeps the drawn screen. */
  warmed: boolean;
  /** The saved viewport a prewarmed replay restores at its first fit. */
  warmRestore: TerminalViewState | null;
  /** A scrollback replay still being written into `term` (trackReplay): the
   *  screen is not complete until it settles, whoever started it. */
  replayPending: Promise<void> | null;
  /** That replay parsed at the PTY's grids: no fit or followed grid resizes `term` under it. */
  gridReplay: Promise<void> | null;
  /** Live ensure/attach calls currently binding this view; closes the gap
   *  between API settlement and `view.id` assignment during mount handoff. */
  inflightAttachCount: number;
  /** Attached PTY ids handed off from an outgoing view while this view is
   *  still binding; detached automatically if this view fails or unmounts unbound. */
  handedOffPtyIds: Set<string>;
  /** Aborted when this view is released so its own stalled ensure/attach releases
   *  its API inflight token immediately instead of deferring detach. */
  abortController: AbortController;
  /** Set only when the tab/session itself is explicitly closed (disposeTerminalPane). */
  ptyDisposed: boolean;
  /** xterm measured its cells with the configured face: it was loaded when xterm opened. */
  fontAtOpen: boolean;
  screen: TerminalScreenState;
  /** What another window handed over, until its screen is written here. */
  carry: TerminalCarry | null;
  /** Puts a carried scroll position and selection back once the first fit has moved the lines. */
  settleCarry: ReturnType<typeof placeTerminalCarry>;
};
const terminalViews = new Map<string, TerminalView>();
/** Last ensured shell profile per live tab so a shell change respawns its PTY even across remounts. */
const terminalShells = new Map<string, string>();
/** Views with an ensure/attach call in flight so an explicit close can dispose a late PTY answer. */
const inflightViews = new Map<string, Set<TerminalView>>();
const DOCK_TERMINAL_KEY = '__dock__';

const TERMINAL_FONT = '400 13px "JetBrains Mono Variable"';

/** The configured face is loaded (or the document has no font loading to wait for). xterm measures its cells once, at open. */
function terminalFontLoaded(): boolean {
  try {
    return document.fonts?.check(TERMINAL_FONT) ?? true;
  } catch {
    return false;
  }
}

/** The grid the pane shows the user now, or null when it shows none that can be measured: a parked or empty box, cells xterm
 *  measured with a fallback face, or no cell metrics yet. */
function measurePaneGrid(view: TerminalView, container: HTMLElement): { cols: number; rows: number } | null {
  if (!view.fontAtOpen || container.closest('[data-parked="true"]')) return null;
  const box = container.getBoundingClientRect();
  if (box.width < 1 || box.height < 1) return null;
  let proposed: { cols: number; rows: number } | undefined;
  try {
    proposed = view.fit.proposeDimensions();
  } catch {
    return null;
  }
  if (!proposed || !(proposed.cols > 0 && proposed.rows > 0)) return null;
  return { cols: Math.floor(proposed.cols), rows: Math.floor(proposed.rows) };
}

function fitTerminalView(view: TerminalView, restore?: TerminalViewState | null): void {
  const current = restore ?? currentTerminalViewState(view);
  const settleCarry = view.settleCarry?.();
  view.settleCarry = null;
  if (view.followSize) view.term.resize(view.followSize.cols, view.followSize.rows);
  else view.fit.fit();
  if (settleCarry) settleCarry();
  else if (current.atBottom) view.term.scrollToBottom();
  else view.term.scrollToLine(Math.min(current.scrollY, view.term.buffer.active.baseY));
}

let unwatchSizeOwner: (() => void) | undefined;
function watchTerminalSizeOwner(): void {
  if (unwatchSizeOwner) return;
  unwatchSizeOwner =
    window.mixdogDesktop.subscribeTermSizeOwner?.((event) => {
      for (const view of terminalViews.values()) {
        if (view.id === event.id) applySizeOwner(view, event);
      }
    }) ?? (() => {});
}

function unwatchTerminalSizeOwnerIfEmpty(): void {
  if (terminalViews.size > 0 || !unwatchSizeOwner) return;
  unwatchSizeOwner();
  unwatchSizeOwner = undefined;
}

function trackInflightView(key: string, view: TerminalView): () => void {
  let set = inflightViews.get(key);
  if (!set) {
    set = new Set();
    inflightViews.set(key, set);
  }
  set.add(view);
  return () => {
    set.delete(view);
    if (set.size === 0) inflightViews.delete(key);
  };
}

function hasActiveTerminalConsumer(ptyId: string, excluding?: TerminalView): boolean {
  for (const other of terminalViews.values()) {
    if (other !== excluding && !other.ptyDisposed && other.id === ptyId) return true;
  }
  return false;
}

/** Transfers feed ownership of `ptyId` to a live consumer (bound or actively binding for `key`),
 *  or detaches it immediately if no consumer will read it. */
function handOffOrDetachPty(key: string, ptyId: string, excluding?: TerminalView): void {
  if (hasActiveTerminalConsumer(ptyId, excluding)) return;
  const current = terminalViews.get(key);
  if (current && current !== excluding && !current.ptyDisposed && current.inflightAttachCount > 0) {
    current.handedOffPtyIds.add(ptyId);
    return;
  }
  window.mixdogDesktop.termDetach?.(ptyId);
}

/** Releases any handed-off PTYs that `view` did not end up binding once its attach calls settle. */
function flushUnboundHandedOffPtys(key: string, view: TerminalView): void {
  if (view.inflightAttachCount > 0 || view.handedOffPtyIds.size === 0) return;
  const pending = [...view.handedOffPtyIds];
  view.handedOffPtyIds.clear();
  if (view.ptyDisposed) return;
  for (const ptyId of pending) {
    if (view.id !== ptyId) handOffOrDetachPty(key, ptyId, view);
  }
}

type AttachedTerminal = Awaited<ReturnType<NonNullable<typeof window.mixdogDesktop.termEnsure>>> & { carried?: true };
type AbortableTerminalDesktop = {
  termEnsure?: (
    id: string | null,
    cwd?: string | null,
    shell?: string | null,
    size?: { cols: number; rows: number } | null,
    signal?: AbortSignal
  ) => Promise<AttachedTerminal>;
  termAttach?: (id: string, signal?: AbortSignal) => Promise<AttachedTerminal | null>;
  termAcknowledge?: (id: string, charCount: number, gen?: number) => void;
  subscribeTabTermData?: (
    id: string,
    listener: (event: { id: string; data: string; reset?: true }, gen?: number) => void
  ) => () => void;
  isTerminalAttached?: (id: string) => boolean;
  terminalFeedGeneration?: (id: string) => number | null;
  terminalSessionGeneration?: (session: unknown) => number | null;
};

type MovingTerminalDesktop = Partial<
  Pick<ReturnType<typeof createTerminalApi>, 'handOverTerminal' | 'keepTerminal' | 'carryTerminal'>
>;

function callTermEnsure(
  id: string | null,
  cwd: string | null,
  shell: string | null,
  size: { cols: number; rows: number } | null,
  signal: AbortSignal
) {
  return (window.mixdogDesktop as AbortableTerminalDesktop).termEnsure?.(id, cwd, shell, size, signal);
}

function callTermAttach(id: string, signal: AbortSignal) {
  return (window.mixdogDesktop as AbortableTerminalDesktop).termAttach?.(id, signal);
}

function isTerminalFeedAttached(id: string): boolean {
  const check = (window.mixdogDesktop as AbortableTerminalDesktop).isTerminalAttached;
  return typeof check === 'function' ? check(id) : true;
}

function getTerminalFeedGeneration(id: string): number | null | undefined {
  const check = (window.mixdogDesktop as AbortableTerminalDesktop).terminalFeedGeneration;
  return typeof check === 'function' ? check(id) : undefined;
}

function getTerminalSessionGeneration(session: unknown): number | null | undefined {
  const check = (window.mixdogDesktop as AbortableTerminalDesktop).terminalSessionGeneration;
  return typeof check === 'function' ? check(session) : undefined;
}

function subscribeViewTermData(view: TerminalView) {
  const desktop = window.mixdogDesktop as AbortableTerminalDesktop;
  const subscribeTab = desktop.subscribeTabTermData;
  const subscribe = window.mixdogDesktop.subscribeTermData as
    | ((listener: (event: { id: string; data: string; reset?: true }, gen?: number) => void) => () => void)
    | undefined;
  const tabId = view.id;
  const register =
    subscribeTab && tabId
      ? (listener: (event: { id: string; data: string; reset?: true }, gen?: number) => void) =>
          subscribeTab(tabId, listener)
      : subscribe;
  if (!register) return undefined;
  return (listener: (event: { id: string; data: string; reset?: true }, gen?: number) => void) =>
    register((event, gen) => {
      if (event.reset === true && event.id === view.id) {
        const currentGen = getTerminalFeedGeneration(event.id);
        if (typeof currentGen === 'number') view.feedGen = currentGen;
      }
      listener(event, gen);
    });
}

/** The attached screen is written: a carried one stands in the view where the other window's did. */
function placeCarry(view: TerminalView, carried?: true): void {
  const { carry } = view;
  view.carry = null;
  if (!carry || !carried) return;
  void view.writer.writeReplay('', () => {
    view.settleCarry = placeTerminalCarry(view.term, carry);
  });
}

/** Releases xterm, addons, write pump and DOM without terminating the backend PTY when `keepPtyAlive` is true. */
function releaseTerminalView(key: string, view: TerminalView, keepPtyAlive: boolean): void {
  if (terminalViews.get(key) === view) terminalViews.delete(key);
  if (keepPtyAlive) {
    view.abortController.abort();
    // Released before it was attached: the next view of the terminal takes it.
    if (view.carry) setTerminalCarry(key, view.carry);
  }
  const owned = new Set<string>(view.handedOffPtyIds);
  view.handedOffPtyIds.clear();
  if (view.id) owned.add(view.id);
  if (keepPtyAlive) {
    for (const ptyId of owned) handOffOrDetachPty(key, ptyId, view);
  }
  // Drop the context-loss listener first so term.dispose()'s WebglAddon teardown
  // does not flip webglUnavailable, and let term.dispose() mark the terminal disposed
  // before WebglAddon disposes so xterm does not switch to its fallback DOM renderer.
  view.webglContextLoss?.dispose();
  view.webglContextLoss = null;
  view.localEcho?.reset();
  detachTerminalOutput(view);
  view.writer.dispose();
  try {
    view.fit.dispose();
  } catch {
    /* already disposed with terminal */
  }
  try {
    view.term.dispose();
  } catch {
    /* already detached */
  }
  releaseWebglRenderer(view);
  unwatchTerminalSizeOwnerIfEmpty();
}

function tryEnableWebglRenderer(view: TerminalView): void {
  if (view.webgl || view.webglUnavailable || !view.term.element) return;
  // A phone keeps xterm's DOM renderer: at a fractional device pixel ratio the WebGL canvas and its glyph atlas disagree on pixel size.
  if (isMobileRemoteSurface()) return;
  const addon = new WebglAddon();
  let contextLossDisposable: { dispose(): void } | undefined;
  try {
    contextLossDisposable = addon.onContextLoss(() => {
      contextLossDisposable?.dispose();
      if (view.webglContextLoss === contextLossDisposable) view.webglContextLoss = null;
      try {
        addon.dispose();
      } catch {
        /* already released by xterm */
      }
      if (view.webgl === addon) {
        view.webgl = null;
        view.webglContext = null;
      }
      // A lost context normally means this window cannot sustain the WebGL
      // renderer. Keep xterm's built-in DOM renderer for the rest of the view
      // instead of repeatedly allocating contexts on every tab attach.
      view.webglUnavailable = true;
      // The DOM renderer's cells have another width.
      view.refit?.();
    });
    view.term.loadAddon(addon);
    view.webgl = addon;
    const canvas = view.term.element.querySelector<HTMLCanvasElement>('canvas:not(.xterm-link-layer)');
    view.webglContext = canvas?.getContext('webgl2') ?? null;
    if (canvas)
      redrawCanvasForLift(canvas, (drawn) => {
        const rendered = view.term.onRender(() => {
          rendered.dispose();
          drawn();
        });
        view.term.refresh(0, view.term.rows - 1);
      });
    view.webglContextLoss = contextLossDisposable;
  } catch {
    contextLossDisposable?.dispose();
    try {
      addon.dispose();
    } catch {
      /* constructor/load failure */
    }
    // WebGL2 can be unavailable under remote desktop, VM, safe-mode, or a
    // blacklisted driver. xterm remains fully functional on its DOM renderer.
    view.webglUnavailable = true;
  }
}

/** Releases the tab's GL context on detach: Chromium caps live WebGL contexts per renderer (~16) and evicts the oldest,
 *  which can be one still on screen. */
function releaseWebglRenderer(view: TerminalView): void {
  const addon = view.webgl;
  if (!addon) return;
  const context = view.webglContext;
  view.webglContextLoss?.dispose();
  view.webglContextLoss = null;
  view.webgl = null;
  view.webglContext = null;
  try {
    addon.dispose();
  } catch {
    /* context already lost */
  }
  // After the dispose: the addon no longer hears of this loss.
  context?.getExtension('WEBGL_lose_context')?.loseContext();
}

/** Main's flow control: output parsed into xterm is acknowledged by its char count and buffer generation. */
function acknowledgeTerminalOutput(id: string, charCount: number, gen?: number): void {
  (window.mixdogDesktop as AbortableTerminalDesktop).termAcknowledge?.(id, charCount, gen);
}

let scrollbackFollowed = false;
/** Settings → Terminal → Scrollback reaches terminals already open. */
function followScrollbackSetting(): void {
  if (scrollbackFollowed) return;
  scrollbackFollowed = true;
  subscribeTerminalScrollback(() => {
    const lines = getTerminalScrollback();
    for (const view of terminalViews.values()) view.term.options.scrollback = lines;
  });
}

function terminalView(key: string): TerminalView {
  const existing = terminalViews.get(key);
  if (existing) return existing;
  armTerminalMonoRefresh();
  followScrollbackSetting();
  const term = new Terminal({
    fontFamily: '"JetBrains Mono Variable", "JetBrains Mono", Consolas, monospace',
    fontSize: 13,
    lineHeight: 1.35,
    scrollback: getTerminalScrollback(),
    cursorBlink: true,
    cursorStyle: 'bar',
    cursorInactiveStyle: 'bar',
    theme: terminalTheme(),
    // Find's match highlights are xterm decorations, a proposed API.
    allowProposedApi: true,
  });
  attachTerminalClipboardKeys(term, IS_MAC, copyTextToClipboard);
  const fit = new FitAddon();
  term.loadAddon(fit);
  const search = new SearchAddon();
  term.loadAddon(search);
  const screen = trackTerminalScreen(term);
  const writer = new TerminalWritePump((data, complete) => {
    screen.wrote(data);
    term.write(data, complete);
  }, acknowledgeTerminalOutput);
  // Relay-served browsers pay a full round trip per echoed keystroke; the
  // predictor paints validated keystrokes immediately. Electron's local PTY
  // needs none of it.
  const localEcho = isRemoteHostRenderer()
    ? new TerminalLocalEcho({
        write: (data) => {
          void writer.writeReplay(data);
        },
        renderAnchor: () => {
          if (writer.hasQueuedOutput) return null;
          const buffer = term.buffer.active;
          if (buffer.type !== 'normal') return null;
          const line = buffer.getLine(buffer.baseY + buffer.cursorY);
          if (!line) return null;
          // Only end-of-line typing predicts: a mid-line insert shifts the
          // tail and cannot be rolled back with a plain erase.
          if (line.translateToString(true).length > buffer.cursorX) return null;
          return buffer.cursorX;
        },
        cols: () => term.cols,
        validationStreak: 1,
      })
    : null;
  const created: TerminalView = {
    id: null,
    feedGen: null,
    term,
    fit,
    search,
    webgl: null,
    webglContext: null,
    webglContextLoss: null,
    webglUnavailable: false,
    writer,
    localEcho,
    followSize: null,
    refit: null,
    sendInput: null,
    warming: null,
    warmed: false,
    warmRestore: null,
    replayPending: null,
    gridReplay: null,
    inflightAttachCount: 0,
    handedOffPtyIds: new Set(),
    abortController: new AbortController(),
    ptyDisposed: false,
    fontAtOpen: false,
    screen,
    carry: takeTerminalCarry(key) ?? null,
    settleCarry: null,
  };
  terminalViews.set(key, created);
  if (created.carry) {
    const { position, replay, cols, rows } = created.carry;
    (window.mixdogDesktop as MovingTerminalDesktop).carryTerminal?.(key, { position, replay, cols, rows });
  }
  watchTerminalSizeOwner();
  return created;
}

// xterm measures cell metrics (and the WebGL glyph atlas) with the face active at open; one refresh when JetBrains Mono loads realigns live terminals.
let terminalMonoRefreshArmed = false;
function armTerminalMonoRefresh() {
  if (terminalMonoRefreshArmed) return;
  terminalMonoRefreshArmed = true;
  try {
    void document.fonts
      .load(TERMINAL_FONT)
      .then(() => {
        for (const view of terminalViews.values()) {
          try {
            view.webgl?.clearTextureAtlas();
          } catch {
            /* atlas rebuilds lazily */
          }
          try {
            // A replay being parsed keeps the PTY's grid: the pane's fit waits for it.
            if (view.gridReplay) view.refit?.();
            else if (!view.followSize) view.fit.fit();
            view.term.refresh(0, Math.max(0, view.term.rows - 1));
          } catch {
            /* a detached terminal refits on its next mount */
          }
        }
      })
      .catch(() => undefined);
  } catch {
    /* font readiness stays cosmetic */
  }
}

/** True when the tab's terminal paints complete in its mount frame: this renderer holds its fully written screen, or the tab never ran. */
export function terminalPaintsAtOnce(terminalId: string): boolean {
  return viewPaintsAtOnce(terminalViews.get(terminalId), Boolean(readTerminalViewState(terminalId)));
}

/** Attaches a running PTY before its pane mounts so the pane paints its screen in its first frame. Resolves false for a shell that never started or has exited; never starts or changes a process. */
export function prewarmTerminal(terminalId: string): Promise<boolean> {
  const existing = terminalViews.get(terminalId);
  if (existing?.id) return Promise.resolve(true);
  if (connectionLinkView()?.terminalsAvailable === false) {
    if (existing) discardUnopenedView(terminalViews, terminalId, existing);
    return Promise.resolve(false);
  }
  const view = existing ?? terminalView(terminalId);
  view.warming ??= (async () => {
    view.inflightAttachCount += 1;
    let replayWrite: Promise<void> | null = null;
    try {
      const attached = await callTermAttach(terminalId, view.abortController.signal);
      // Released meanwhile, or attached by a pane that mounted first.
      if (terminalViews.get(terminalId) !== view) {
        if (attached && !view.ptyDisposed) handOffOrDetachPty(terminalId, attached.id, view);
        return false;
      }
      if (view.id) return true;
      if (!attached) {
        discardUnopenedView(terminalViews, terminalId, view);
        return false;
      }
      view.id = attached.id;
      const attachedGen = getTerminalSessionGeneration(attached);
      if (attachedGen !== undefined) view.feedGen = attachedGen;
      view.handedOffPtyIds.delete(attached.id);
      followConptyResize(view.term, attached.conptyBuild);
      applyEnsuredSizeOwner(view, attached.sizeOwner);
      // The replay is parsed at the grids the PTY wrote it at, and xterm left at its grid for the output after it, an empty replay
      // too; a core that does not name them leaves the saved grid's guess.
      const grids = terminalReplayGrids(attached.replayGrids, attached.replay.length);
      if (!attached.replay) clearTerminalViewState(terminalId);
      if (attached.replay || grids) {
        view.warmRestore = attached.replay && !attached.carried ? readTerminalViewState(terminalId) : null;
        if (!grids && view.warmRestore) view.term.resize(view.warmRestore.cols, view.warmRestore.rows);
        view.localEcho?.reset();
        replayWrite = trackReplay(view, attached.replay, undefined, grids);
      }
      placeCarry(view, attached.carried);
      attachTerminalOutput(view, subscribeViewTermData(view), acknowledgeTerminalOutput);
      view.warmed = true;
    } finally {
      view.inflightAttachCount = Math.max(0, view.inflightAttachCount - 1);
      flushUnboundHandedOffPtys(terminalId, view);
    }
    await replayWrite;
    return true;
  })()
    .catch(() => {
      if (!view.id) discardUnopenedView(terminalViews, terminalId, view);
      return false;
    })
    .finally(() => {
      view.warming = null;
    });
  return view.warming;
}

/** What another window needs to show the terminal as this one does, read while its output is held; null when this window does not show it. */
export async function collectTerminalCarry(id: string): Promise<TerminalCarry | null> {
  const view = terminalViews.get(id);
  if (!view?.id) return view?.carry ?? waitingTerminalCarry(id) ?? null;
  let carry: TerminalCarry | null = null;
  // Queued behind all output up to `position`, and ahead of what follows it.
  const reading = await (window.mixdogDesktop as MovingTerminalDesktop).handOverTerminal?.(view.id, (position) => ({
    read: view.writer.writeReplay('', () => {
      carry = readTerminalCarry(view.term, view.screen, position);
    }),
  }));
  await reading?.read;
  return carry;
}

/** A terminal collected for another window stays here: its output goes on. False when this window does not show it. */
export function keepTerminal(id: string): boolean {
  const view = terminalViews.get(id);
  if (!view?.id) return false;
  (window.mixdogDesktop as MovingTerminalDesktop).keepTerminal?.(view.id);
  return true;
}

/** Tabs asked to clear before their pane showed their screen. */
const pendingClears = new Set<string>();

/** xterm's own clear keeps a view the user had scrolled up from following the output after it. */
function clearToEnd(term: Terminal): void {
  term.scrollToBottom();
  term.clear();
}

/** "Clear": empties this window's screen and scrollback of `id`, after any
 *  replay still being written; the shell and its process are untouched. */
export function clearTerminal(id: string): void {
  const view = terminalViews.get(id);
  if (!view?.id) {
    pendingClears.add(id);
    return;
  }
  void (view.replayPending ?? Promise.resolve()).then(() => {
    if (terminalViews.get(id) === view) clearToEnd(view.term);
  });
}

export async function disposeTerminalPane(id: string): Promise<void> {
  pendingClears.delete(id);
  const view = terminalViews.get(id);
  if (view) view.ptyDisposed = true;
  const inflight = inflightViews.get(id);
  if (inflight) {
    for (const pending of inflight) pending.ptyDisposed = true;
  }
  terminalShells.delete(id);
  clearTerminalViewState(id);
  forgetTerminalModifiers(id);
  const ptyId = view?.id || id;
  if (view) releaseTerminalView(id, view, false);
  await window.mixdogDesktop.termDispose?.(ptyId);
}

/** Terminal ink stays dark in every theme (01-tokens.css), so the match colors
 *  are fixed: --mx-yellow-500 at 32% over --mx-terminal-bg, and solid for the current one. */
const FIND_DECORATIONS = {
  matchBackground: '#5a4e34',
  matchOverviewRuler: '#f2cf76',
  activeMatchBackground: '#f2cf76',
  activeMatchColorOverviewRuler: '#f2cf76',
};

function validPattern(query: string, regex: boolean): boolean {
  if (!regex) return true;
  try {
    new RegExp(query);
    return true;
  } catch {
    return false;
  }
}

/** Find over the terminal `key` this window shows. */
function terminalSearch(key: string): TerminalSearch {
  const listeners = new Set<(results: { index: number; count: number }) => void>();
  return {
    find(query, options, step) {
      const addon = terminalViews.get(key)?.search;
      if (!addon) return;
      // A pattern still being typed matches nothing.
      if (!validPattern(query, options.regex)) {
        addon.clearDecorations();
        for (const listener of listeners) listener({ index: -1, count: 0 });
        return;
      }
      const searchOptions = { ...options, decorations: FIND_DECORATIONS };
      if (step < 0) addon.findPrevious(query, searchOptions);
      else addon.findNext(query, { ...searchOptions, incremental: step === 0 });
    },
    clear() {
      terminalViews.get(key)?.search.clearDecorations();
    },
    onResults(listener) {
      listeners.add(listener);
      const subscription = terminalViews
        .get(key)
        ?.search.onDidChangeResults(({ resultIndex, resultCount }) =>
          listener({ index: resultIndex, count: resultCount })
        );
      return () => {
        listeners.delete(listener);
        subscription?.dispose();
      };
    },
  };
}

function cssVar(name: string, fallback: string): string {
  if (typeof document === 'undefined') return fallback;
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

function terminalTheme() {
  const background = cssVar('--mx-terminal-bg', '#121215');
  const foreground = cssVar('--mx-terminal-fg', '#e9e9e9');
  return {
    background,
    foreground,
    cursor: foreground,
    cursorAccent: background,
    selectionBackground: 'rgba(255, 255, 255, .28)',
    black: '#000000',
    red: '#cd3131',
    green: '#0dbc79',
    yellow: '#e5e510',
    blue: '#2472c8',
    magenta: '#bc3fbc',
    cyan: '#11a8cd',
    white: '#e5e5e5',
    brightBlack: '#666666',
    brightRed: '#f14c4c',
    brightGreen: '#23d18b',
    brightYellow: '#f5f543',
    brightBlue: '#3b8eea',
    brightMagenta: '#d670d6',
    brightCyan: '#29b8db',
    brightWhite: '#e5e5e5',
  };
}

export default function TerminalPane({
  cwd,
  terminalId,
  shell = '',
  active = true,
  attachOnly = false,
  revealed = true,
  onReady,
}: {
  cwd: string | null;
  terminalId?: string;
  /** Shell profile id the PTY spawns with; '' is the OS default. */
  shell?: string;
  active?: boolean;
  /** Warm-up mount: attach to the PTY only if it is already running
   *  (termAttach), never start, respawn or dispose one. The first render
   *  without it (the real open) runs the usual ensure (terminal-connect-gate). */
  attachOnly?: boolean;
  /** False while a loading cover hides the pane: a hidden element cannot take
   *  focus, so a requested focus waits until the pane shows. */
  revealed?: boolean;
  onReady?: () => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const viewRef = useRef<TerminalView | null>(null);
  const fitSchedulerRef = useRef<StableTerminalFitScheduler<TerminalViewState> | null>(null);
  const onReadyRef = useRef(onReady);
  onReadyRef.current = onReady;
  const attachOnlyRef = useRef(attachOnly);
  attachOnlyRef.current = attachOnly;
  const revealedRef = useRef(revealed);
  revealedRef.current = revealed;
  /** The real open of a warm-up mount (set by the mount effect). */
  const openRef = useRef<(() => void) | null>(null);
  // The mount effect's ensure pipeline outlives renders; a stale captured
  // `active` skipped the boot-complete focus when the tab activated while
  // the PTY was still spawning (cold entry via Ctrl+Arrow).
  const activeRef = useRef(active);
  activeRef.current = active;
  const key = terminalId || DOCK_TERMINAL_KEY;
  const [dropState, setDropState] = useState<FileDropState | null>(null);
  useEffect(() => onWindowDragExit(() => setDropState(null)), []);
  const [find, setFind] = useState({ open: false, nonce: 0 });
  const hoveredLink = useRef<TerminalLink | null>(null);
  const [linkHint, setLinkHint] = useState<{ kind: TerminalLink['kind']; x: number; y: number } | null>(null);
  const [linkMenu, setLinkMenu] = useState<ScmContextMenuState | null>(null);
  const search = useMemo(() => terminalSearch(key), [key]);
  const phoneLayout = useMobileRemoteSurface();
  beginBootSurface('terminal', key);
  reportBootSurfaceStage('terminal', key, 'module');
  // While the phone shows this terminal its grid is the PTY's: renew the claim
  // for the host's lease, and hand the size back (so the PC fits its own pane
  // again) the moment the phone stops showing it. Declared before the mount
  // effect so unmount releases ownership before `terminalViews` drops the view.
  useEffect(() => {
    if (!active || !phoneLayout) return undefined;
    const beat = window.setInterval(() => {
      const view = terminalViews.get(key) ?? viewRef.current;
      if (!view?.id) return;
      const grid = view.fit.proposeDimensions() ?? view.term;
      sendSizeOwnerHeartbeat(window.mixdogDesktop, view.id, grid.cols, grid.rows);
    }, SIZE_OWNER_HEARTBEAT_MS);
    return () => {
      window.clearInterval(beat);
      fitSchedulerRef.current?.invalidateResize();
      const view = terminalViews.get(key) ?? viewRef.current;
      if (view?.id && !view.ptyDisposed) sendSizeOwnerRelease(window.mixdogDesktop, view.id);
    };
  }, [active, key, phoneLayout]);
  useEffect(() => {
    const container = host.current;
    if (!container) return undefined;
    let disposed = false;
    let stopCommands: (() => void) | undefined;
    let observer: ResizeObserver | undefined;
    let dataDisposable: { dispose(): void } | undefined;
    let imeDetach: (() => void) | undefined;
    let scrollDisposable: { dispose(): void } | undefined;
    let revealTimer = 0;
    let persistTimer = 0;
    let retryTimer = 0;
    let retryDelay = 1000;
    let noticeShown = false;
    let pendingRestore: TerminalViewState | null = null;
    let replayOnReattach = false;
    // Do not overwrite persisted viewport state before ensure, replay, and any saved viewport restore finish.
    let viewStateReady = false;
    const view = terminalView(key);
    viewRef.current = view;
    const { term } = view;
    const modifiers = terminalModifiers(key);
    let fitDebounce = 0;
    const schedulePersist = () => {
      if (!terminalViewStateChanged(key, view)) return;
      window.clearTimeout(persistTimer);
      persistTimer = window.setTimeout(() => {
        persistTimer = 0;
        if (!disposed && viewStateReady) writeTerminalViewState(key, view);
      }, 120);
    };
    // A replay is parsed at the grids the PTY wrote it at: no fit resizes xterm under it, and one held back runs once it is written.
    let fitHeldOn: Promise<void> | null = null;
    const fitScheduler = new StableTerminalFitScheduler<TerminalViewState>({
      isActive: () => {
        if (disposed || !activeRef.current) return false;
        const replay = view.gridReplay;
        if (!replay) return true;
        if (fitHeldOn !== replay) {
          fitHeldOn = replay;
          void replay.then(() => {
            if (fitHeldOn === replay) fitHeldOn = null;
            if (!disposed) fitScheduler.schedule();
          });
        }
        return false;
      },
      isMeasurable: () => {
        const rect = container.getBoundingClientRect();
        return rect.width >= 1 && rect.height >= 1;
      },
      currentGrid: () => ({ cols: term.cols, rows: term.rows }),
      proposeGrid: () => view.followSize ?? view.fit.proposeDimensions() ?? null,
      fit: (restore) => {
        fitTerminalView(view, restore);
        if (view.id && !view.replayPending) viewStateReady = true;
      },
      emitResize: ({ cols, rows }) => {
        // A followed grid is the phone's: never send it back as our own.
        if (!view.id || view.followSize) return false;
        window.mixdogDesktop.termResize?.(view.id, cols, rows, isMobileRemoteSurface());
        return true;
      },
      onSettled: () => {
        if (viewStateReady) writeTerminalViewState(key, view);
        // A replay still being written is not a ready screen; its own fit,
        // once written, settles again.
        if (view.id && !view.replayPending && term.element?.querySelector('.xterm-screen')) {
          onReadyRef.current?.();
        }
      },
      requestFrame: (callback) => window.requestAnimationFrame(callback),
      cancelFrame: (id) => window.cancelAnimationFrame(id),
    });
    fitSchedulerRef.current = fitScheduler;
    const refit = () => {
      fitScheduler.invalidateResize();
      fitScheduler.schedule();
    };
    view.refit = refit;
    if (term.element) container.appendChild(term.element);
    else {
      view.fontAtOpen = terminalFontLoaded();
      term.open(container);
      followTerminalEnd(term);
    }
    if (activeRef.current || view.warmed) tryEnableWebglRenderer(view);
    view.warmed = false;
    if (terminalPaintsAtOnce(key)) {
      const restore = view.warmRestore;
      view.warmRestore = null;
      if (view.id && !restore) viewStateReady = true;
      fitScheduler.schedule(restore);
      if (term.element?.querySelector('.xterm-screen')) onReadyRef.current?.();
    }
    revealTimer = window.setTimeout(() => {
      revealTimer = 0;
      if (!disposed && term.element?.querySelector('.xterm-screen')) {
        onReadyRef.current?.();
      }
    }, 1_500);
    scrollDisposable = term.onScroll(schedulePersist);
    // Typing goes on into a terminal that comes from another window while it is attached here.
    const typedEarly: string[] = [];
    let earlyInput = view.carry ? term.onData((data) => typedEarly.push(data)) : null;
    const stopCursorBlink = blinkTerminalCursor(term, container);
    const runEnsure = async (mode: TerminalConnectMode) => {
      const previousShell = terminalShells.get(key);
      const shellChanged = previousShell !== undefined && previousShell !== shell;
      // A warm-up never respawns: the open's ensure applies the shell change.
      if (mode === 'attach' && shellChanged) return;
      // Only the core knows whether this ensure starts the shell: it always carries the grid the user sees, which a shell it starts
      // starts at and a running one ignores. It is the pane's layout when the ensure is asked for, read before this mount focuses the
      // terminal (so before any keypad that focus raises). A pane that cannot be measured asks at once, with none (the core's default).
      const size = mode === 'ensure' && activeRef.current ? measurePaneGrid(view, container) : null;
      // A strip shell change respawns THIS tab's PTY: dispose the old
      // process, clear the scrollback, and let ensure() below create the
      // replacement under the same terminal id (tab identity holds).
      if (shellChanged) {
        const previous = view.id || terminalId || key;
        detachTerminalOutput(view);
        view.id = null;
        view.feedGen = null;
        terminalShells.delete(key);
        clearTerminalViewState(key);
        view.localEcho?.reset();
        await view.writer.writeReplay('', () => {
          try {
            term.reset();
          } catch {
            /* fresh spawn repaints anyway */
          }
        });
        await window.mixdogDesktop.termDispose?.(previous);
        if (disposed) return;
      }
      const ensureNow = () =>
        callTermEnsure(view.id ?? terminalId ?? null, cwd, shell || null, size, view.abortController.signal);
      const untrackInflight = trackInflightView(key, view);
      view.inflightAttachCount += 1;
      let ensured: Awaited<ReturnType<typeof ensureNow>> | null | undefined;
      let alreadyAttached = false;
      let isNewPty = false;
      let reattached = false;
      let disposeAfterMountId: string | null = null;
      try {
        if (mode === 'attach') {
          const liveFeedGen = view.id !== null ? getTerminalFeedGeneration(view.id) : null;
          const upToDate =
            view.id !== null &&
            !replayOnReattach &&
            (liveFeedGen === undefined
              ? isTerminalFeedAttached(view.id)
              : liveFeedGen !== null && view.feedGen === liveFeedGen);
          if (upToDate && view.id !== null) {
            // Already bound and streaming this exact snapshot generation on the current link:
            // avoid a redundant refresh attach whose snapshot cut would drop in-flight deltas.
            alreadyAttached = true;
            ensured = { id: view.id, replay: '' };
          } else {
            ensured = await callTermAttach(view.id || terminalId || key, view.abortController.signal);
            // Not running: the open's ensure starts it.
            if (!ensured) {
              if (overStoredView && !attachOnlyRef.current && !disposed)
                term.write(`${t('Check the connection, then try again.')}\r\n`);
              return;
            }
          }
        } else ensured = await ensureNow();
        reportBootSurfaceStage('terminal', key, 'data', ensured ? 'pty-ready' : 'shell-only');
        if (!ensured) {
          if (!disposed) onReadyRef.current?.();
          return;
        }
        if (disposed) {
          // Only an explicit tab/session close kills a PTY whose ensure() settled
          // after unmount; hiding a pane detaches this window's feed subscription
          // unless another active mount already took over or is binding this terminal.
          if (view.ptyDisposed) {
            disposeAfterMountId = ensured.id;
          } else {
            handOffOrDetachPty(key, ensured.id, view);
          }
        } else {
          // A viewport saved under the id is another view's or an earlier shell's, never this new one's.
          if (ensured.spawned === true) clearTerminalViewState(key);
          isNewPty = view.id !== ensured.id;
          const sessionGen = alreadyAttached ? undefined : getTerminalSessionGeneration(ensured);
          // Redraw from snapshot only when the authoritative feed generation differs from what this
          // view has already rendered (e.g. replacement PTY or post-outage snapshot), never when a
          // relink resumed seamlessly in replay mode on the same generation. A shell this ensure
          // started under the id the view holds (the warmed one exited) is never what it shows.
          reattached =
            !isNewPty &&
            !alreadyAttached &&
            (ensured.spawned === true ||
              (sessionGen !== undefined ? sessionGen !== null && view.feedGen !== sessionGen : replayOnReattach));
          replayOnReattach = false;
          view.id = ensured.id;
          if (sessionGen !== undefined && (isNewPty || reattached)) {
            view.feedGen = sessionGen;
          }
          view.handedOffPtyIds.delete(ensured.id);
        }
      } finally {
        untrackInflight();
        view.inflightAttachCount = Math.max(0, view.inflightAttachCount - 1);
        flushUnboundHandedOffPtys(key, view);
      }
      if (disposeAfterMountId) {
        await window.mixdogDesktop.termDispose?.(disposeAfterMountId);
        return;
      }
      if (disposed || !ensured) return;
      // An answer without `sizeOwner` means nobody owns the size: a follower that missed the release stops following.
      if (!alreadyAttached) {
        followConptyResize(term, ensured.conptyBuild);
        applyEnsuredSizeOwner(view, ensured.sizeOwner);
      }
      view.shell = shell;
      terminalShells.set(key, shell);
      if (isNewPty || ensured.spawned === true) fitScheduler.invalidateResize();
      // A warm-up's replay still being written (opened mid-replay) finishes
      // before this pane fits and reports ready, with its saved viewport.
      let replayWrite: Promise<void> | null = view.replayPending;
      if (replayWrite && view.warmRestore) {
        pendingRestore = view.warmRestore;
        view.warmRestore = null;
      }
      // The replay is parsed at the grids the PTY wrote it at (a shell this ensure started: its spawn grid), leaving xterm at the
      // PTY's grid for the output after it. A core that does not name them leaves the saved grid's guess.
      const grids = terminalReplayGrids(ensured.replayGrids, ensured.replay?.length ?? 0);
      if (isNewPty && !ensured.replay) {
        // A restored tab backed by a fresh PTY must not inherit the old
        // process's viewport position.
        clearTerminalViewState(key);
      }
      if (isNewPty && (ensured.replay || grids)) {
        pendingRestore =
          ensured.replay && ensured.spawned !== true && !ensured.carried ? readTerminalViewState(key) : null;
        if (!grids && pendingRestore) term.resize(pendingRestore.cols, pendingRestore.rows);
        view.localEcho?.reset();
        replayWrite = trackReplay(view, ensured.replay, undefined, grids);
      } else if (!isNewPty && reattached) {
        view.localEcho?.reset();
        replayWrite = trackReplay(
          view,
          ensured.replay,
          () => {
            try {
              term.reset();
            } catch {
              /* disposed mid-reattach */
            }
          },
          grids
        );
      }
      placeCarry(view, ensured.carried);
      // A retry after a failed attempt must not stack a second subscription
      // or key handler onto the same view.
      attachTerminalOutput(view, subscribeViewTermData(view), acknowledgeTerminalOutput);
      const sendToPty = (rawData: string) => {
        if (!view.id) return;
        // Armed phone Ctrl/Alt apply to the next input, typed or from the bar.
        const data = applyTerminalModifiers(rawData, modifiers.take());
        view.localEcho?.onInput(data);
        window.mixdogDesktop.termWrite?.(view.id, data);
      };
      view.sendInput = sendToPty;
      // ibus/Linux IME commits reach xterm's onData several times; the guard
      // sends each commit once and keeps xterm from re-reading it.
      const imeGuard = IS_LINUX && term.textarea ? new TerminalImeGuard(sendToPty, term.textarea) : null;
      if (imeGuard && term.element) imeDetach ??= imeGuard.attach(term.element);
      dataDisposable ??= term.onData((data) => {
        const out = imeGuard ? imeGuard.filter(data) : data;
        if (out !== '') sendToPty(out);
      });
      earlyInput?.dispose();
      earlyInput = null;
      for (const data of typedEarly.splice(0)) sendToPty(data);
      if (replayWrite) await replayWrite;
      if (disposed) return;
      if (pendingClears.delete(key)) clearToEnd(term);
      // A command a chat code block sent to this terminal is entered once the
      // PTY is attached, including one sent before the pane existed.
      stopCommands ??= onTerminalCommandRequested(key, (input) => {
        if (view.id) window.mixdogDesktop.termWrite?.(view.id, input);
      });
      // Restored split ratios settle in the commit before this frame. Fitting
      // earlier leaves xterm with the startup pane's stale row count and a
      // malformed viewport scrollbar.
      if (pendingRestore) {
        fitScheduler.schedule(pendingRestore);
        pendingRestore = null;
      } else {
        viewStateReady = true;
        fitScheduler.schedule();
      }
      if (!observer) {
        // A soft keyboard or sheet slide fires a burst of observations; fit
        // (and the PTY resize it emits) once the layout has been quiet.
        observer = new ResizeObserver(() => {
          window.clearTimeout(fitDebounce);
          fitDebounce = window.setTimeout(() => {
            fitDebounce = 0;
            fitScheduler.schedule();
          }, FIT_DEBOUNCE_MS);
        });
        observer.observe(container);
        const surface = container.parentElement;
        if (surface) observer.observe(surface);
        const persistentRoot = container.closest<HTMLElement>('.session-terminal-surface-container');
        if (persistentRoot && persistentRoot !== surface) {
          observer.observe(persistentRoot);
        }
      }
    };
    // The PTY host can be down (worker exit, ensure timeout, spawn failure).
    // Surface it once, reveal the pane, and keep retrying: TerminalHost
    // lazily respawns its worker on the next ensure().
    // Over a phone's stored view a pane starts no shell, then or once the PC is there: it only joins a running one.
    const overStoredView = isStoredViewShown();
    const connectGate = createTerminalConnectGate(attachOnlyRef.current || overStoredView, (mode) => {
      if (disposed || connectionLinkView()?.terminalsAvailable === false) return Promise.resolve();
      return runEnsure(mode).catch((error: unknown) => {
        if (disposed) return;
        // Notice/reveal are best-effort (the terminal may already be
        // disposed); retry scheduling must always run.
        if (!noticeShown) {
          noticeShown = true;
          const summary = errorSummary(error);
          const raw = errorMessageText(error);
          const detail = raw && raw !== summary ? `${summary} (${raw})` : summary;
          const line = detail
            ? t('Terminal service unavailable ({{detail}}). Retrying…', { detail })
            : t('Terminal service unavailable. Retrying…');
          try {
            term.write(`\r\n\x1b[31m${line}\x1b[0m\r\n`);
          } catch {
            /* xterm disposed mid-failure */
          }
          reportRendererFailure('unhandled-rejection', error, {
            components: ['TerminalPane'],
            failureCode: 'terminal-pty-unavailable',
          });
        }
        try {
          onReadyRef.current?.();
        } catch {
          /* gate consumer threw */
        }
        retryTimer = window.setTimeout(() => {
          retryTimer = 0;
          if (!disposed) attemptEnsure();
        }, retryDelay);
        retryDelay = Math.min(retryDelay * 2, 5000);
      });
    });
    const attemptEnsure = () => {
      if (disposed || connectionLinkView()?.terminalsAvailable === false) return;
      connectGate.connect();
    };
    const onRemoteReconnected = () => {
      if (retryTimer) {
        window.clearTimeout(retryTimer);
        retryTimer = 0;
      }
      retryDelay = 1000;
      view.localEcho?.reset();
      // The new connection holds none of this phone's size claims.
      refit();
      attemptEnsure();
    };
    const onConnectionReattached = () => {
      replayOnReattach = true;
      onRemoteReconnected();
    };
    openRef.current = () => {
      if (!disposed && !isStoredViewShown()) connectGate.open();
    };
    window.addEventListener('mixdog:remote-reconnected', onRemoteReconnected);
    window.addEventListener(CONNECTION_REATTACHED_EVENT, onConnectionReattached);
    // A server without terminals: the pane says so instead of retrying.
    if (connectionLinkView()?.terminalsAvailable !== false) attemptEnsure();
    else onReadyRef.current?.();
    // A phone raises its keypad only for a focus inside the opening tap's activation window,
    // and only when an explicit user action requested focus. After the ensure above read the
    // pane's grid: the keypad this raises shrinks it afterwards on every entry path alike.
    if (activeRef.current && !attachOnlyRef.current && revealedRef.current && consumeTerminalFocus(key)) {
      try {
        term.focus();
      } catch {
        /* element not measurable yet */
      }
    }
    return () => {
      disposed = true;
      openRef.current = null;
      window.removeEventListener('mixdog:remote-reconnected', onRemoteReconnected);
      window.removeEventListener(CONNECTION_REATTACHED_EVENT, onConnectionReattached);
      window.clearTimeout(fitDebounce);
      fitScheduler.dispose();
      if (fitSchedulerRef.current === fitScheduler) fitSchedulerRef.current = null;
      if (view.refit === refit) view.refit = null;
      view.sendInput = null;
      window.clearTimeout(revealTimer);
      window.clearTimeout(persistTimer);
      if (retryTimer) window.clearTimeout(retryTimer);
      if (viewStateReady) writeTerminalViewState(key, view);
      stopCommands?.();
      observer?.disconnect();
      dataDisposable?.dispose();
      imeDetach?.();
      scrollDisposable?.dispose();
      earlyInput?.dispose();
      stopCursorBlink();
      // Release xterm, addons, write pump and DOM when no pane shows this
      // terminal; the PTY stays running and replays on the next open.
      releaseTerminalView(key, view, !view.ptyDisposed);
      if (viewRef.current === view) viewRef.current = null;
    };
  }, [cwd, key, shell, terminalId]);
  // Declared after the mount effect, whose view it links; the same inputs remake both.
  // biome-ignore lint/correctness/useExhaustiveDependencies: cwd, shell and terminalId remake the view this registers on.
  useEffect(() => {
    const view = terminalViews.get(key);
    if (!view) return undefined;
    const surface = host.current?.parentElement ?? null;
    const provider = view.term.registerLinkProvider({
      provideLinks(y, callback) {
        const line = view.term.buffer.active.getLine(y - 1);
        if (!line) return callback(undefined);
        const { text, cells } = terminalLineCells(line);
        const links = terminalLinksIn(text).filter((link) => link.kind === 'url' || terminalPathsOpenable(key));
        if (!links.length) return callback(undefined);
        callback(
          links.map((link) => ({
            range: { start: { x: cells[link.start] + 1, y }, end: { x: cells[link.end - 1] + 1, y } },
            text: link.text,
            decorations: { pointerCursor: true, underline: true },
            activate: (event) => {
              if (event.ctrlKey || event.metaKey) openTerminalLink(key, link);
            },
            hover: (event) => {
              hoveredLink.current = link;
              const box = surface?.getBoundingClientRect();
              setLinkHint({ kind: link.kind, x: event.clientX - (box?.left ?? 0), y: event.clientY - (box?.top ?? 0) });
            },
            leave: () => {
              hoveredLink.current = null;
              setLinkHint(null);
            },
          }))
        );
      },
    });
    return () => {
      provider.dispose();
      hoveredLink.current = null;
      setLinkHint(null);
    };
  }, [cwd, key, shell, terminalId]);
  // The warm-up ends (the real open): the ensure runs whatever the warm-up
  // found, since a shell it attached to can have exited since.
  useEffect(() => {
    if (!attachOnly) openRef.current?.();
  }, [attachOnly]);
  useEffect(() => {
    const view = terminalViews.get(key);
    applyTerminalActivity(active, {
      enableRenderer: () => {
        if (view) tryEnableWebglRenderer(view);
      },
      releaseRenderer: () => {
        if (view && !attachOnly) releaseWebglRenderer(view);
      },
      scheduleFit: () => fitSchedulerRef.current?.schedule(),
      pauseFit: () => fitSchedulerRef.current?.pause(),
    });
  }, [active, attachOnly, key]);
  useEffect(() => {
    if (!active || attachOnly || !revealed) return undefined;
    const focusTerm = () => {
      try {
        terminalViews.get(key)?.term.focus();
      } catch {
        /* disposed mid-focus */
      }
    };
    const stop = registerActiveTerminalFocus(key, focusTerm);
    if (consumeTerminalFocus(key)) focusTerm();
    return stop;
  }, [active, attachOnly, key, revealed]);
  const serverLink = useConnectionLink();
  const modifiers = terminalModifiers(key);
  const sendBarKey = (barKey: TerminalBarKey) => {
    const view = terminalViews.get(key);
    view?.sendInput?.(terminalBarSequence(barKey, view.term.modes.applicationCursorKeysMode));
  };
  let connectionNote = null;
  if (serverLink?.terminalsAvailable === false) {
    connectionNote = (
      <div
        className="terminal-connection-note mx-empty-state mx-empty-state-cover"
        ref={emptyStateHost}
        data-kind="unavailable"
        role="note"
      >
        {t('Terminals are not available on this server.')}
      </div>
    );
  } else if (isConnectionDown(serverLink)) {
    connectionNote = (
      <div className="terminal-connection-note" role="status">
        {t('Disconnected — reconnecting…')}
      </div>
    );
  }
  const hoverDrop = (event: DragEvent<HTMLDivElement>) => {
    const state = localPathDropState(event.dataTransfer);
    if (!state) return;
    event.stopPropagation();
    if (state === 'zone') event.preventDefault();
    event.dataTransfer.dropEffect = state === 'zone' ? 'copy' : 'none';
    setDropState(state);
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: drag-and-drop file target; the terminal surface is not a control
    <div
      className={`dock-terminal-surface${dropState === 'zone' ? ' mx-drop-zone' : ''}`}
      data-drag-invalid={dropState === 'invalid' ? '' : undefined}
      onKeyDownCapture={(event) => {
        if (!isTerminalFindChord(event.nativeEvent, IS_MAC)) return;
        event.preventDefault();
        event.stopPropagation();
        setFind((current) => ({ open: true, nonce: current.nonce + 1 }));
      }}
      onContextMenu={(event) => {
        const link = hoveredLink.current;
        if (!link) return;
        event.preventDefault();
        setLinkMenu(terminalLinkMenu(key, link, pointerMenuPoint(event)));
      }}
      onDragEnter={hoverDrop}
      onDragOver={hoverDrop}
      onDragLeave={(event) => {
        if (event.currentTarget.contains(event.relatedTarget as Node)) return;
        setDropState(null);
      }}
      onDrop={(event) => {
        if (localPathDropState(event.dataTransfer) !== 'zone') return;
        event.preventDefault();
        event.stopPropagation();
        setDropState(null);
        const paths = droppedLocalPaths(event.dataTransfer);
        const text = terminalPathText(paths);
        if (!text) return;
        const view = terminalView(key);
        view.term.paste(text);
        view.term.focus();
      }}
    >
      <div className="dock-terminal" ref={host} />
      {linkHint && !linkMenu && (
        <span className="terminal-link-hint" style={{ left: linkHint.x, top: linkHint.y }} aria-hidden="true">
          {`${linkHint.kind === 'url' ? t('Open link') : t('Open in editor')} (${IS_MAC ? t('Cmd+click') : t('Ctrl+click')})`}
        </span>
      )}
      <ScmContextMenu state={linkMenu} onClose={() => setLinkMenu(null)} />
      {find.open && (
        <TerminalFindBar
          search={search}
          focusNonce={find.nonce}
          onClose={() => {
            setFind((current) => ({ ...current, open: false }));
            try {
              terminalViews.get(key)?.term.focus();
            } catch {
              /* disposed meanwhile */
            }
          }}
        />
      )}
      {connectionNote}
      {phoneLayout && active ? <TerminalKeyBar modifiers={modifiers} onKey={sendBarKey} /> : null}
    </div>
  );
}

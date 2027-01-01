import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';

import { UNSEEN_PAGE_MS } from '../shared/unseen-time';
import { disposeTerminalPane } from './lazy-widgets';
import { reportRendererFailure } from './RendererRecovery';
import { type SessionTerminalPlace, SessionTerminalTabs } from './SessionTerminalTabs';
import { useSideViewArrangement } from './side-view-title';
import { releaseSessionTerminalTabs, sessionTerminalId } from './session-terminal-tabs';
import { useSlotRemeasure } from './surface-slot-remeasure';
import {
  applySurfaceInteractivity,
  expandedSurfaceRect,
  placeFixedSurface,
  preferredSurfaceSlot,
  renderSurfaceRoot,
  unmountSurfaceRoot,
} from './surface-slots';
import { cachedShellProfiles, loadShellProfiles } from './terminal-shell-profiles';
import { syncExpandedSurfaceFlag } from './expanded-surface-flag';
import { ArrivedPanel } from './separate/ArrivedPanel';
import { registerTerminalPathOpener, type TerminalPathRequest } from './terminal-links';

type TerminalSurfaceSlot = {
  active: boolean;
  foreground: boolean;
  /** Its sheet slides closed: pixels kept, interaction gone (applySurfaceInteractivity). */
  exiting: boolean;
  cwd: string | null;
  place?: SessionTerminalPlace;
};

type TerminalSurface = {
  sessionId: string;
  cwd: string | null;
  /** Rendered by a warm-up (prewarm) and not opened since: its panes only
   *  attach to shells already running, never start or change one. */
  warm: boolean;
  /** Ends the warm-up when nothing opens it. */
  warmEnd?: ReturnType<typeof setTimeout>;
  expanded: boolean;
  /** True while a microtask is scheduled to unmount this surface if still hidden. */
  releaseQueued: boolean;
  /** Side dock header widened while this surface is expanded. */
  header: HTMLElement | null;
  container: HTMLDivElement;
  root: Root;
  slots: Map<HTMLDivElement, TerminalSurfaceSlot>;
};

type SessionTerminalSurfaceRenderProps = {
  sessionId: string;
  cwd: string | null;
  active: boolean;
  foreground: boolean;
  parked: boolean;
  /** Warm-up render (TerminalSurface.warm): attach-only panes. */
  attachOnly: boolean;
  expanded: boolean;
  onToggleExpanded(): void;
  place?: SessionTerminalPlace;
};

type SessionTerminalSurfaceRenderer = (props: SessionTerminalSurfaceRenderProps) => ReactNode;

export { sessionTerminalId };

type SessionTerminalSurfaceDisposer = (terminalId: string) => void;

export function reportingTerminalDisposer(
  dispose: (terminalId: string) => Promise<void>,
  report: (phase: 'unhandled-rejection', error: unknown) => void
): SessionTerminalSurfaceDisposer {
  return (terminalId) => {
    dispose(terminalId).catch((error: unknown) => report('unhandled-rejection', error));
  };
}

const disposeDefaultTerminalSurface = reportingTerminalDisposer(disposeTerminalPane, reportRendererFailure);

interface SessionTerminalSurfaceController {
  registerSlot(
    sessionId: string,
    node: HTMLDivElement,
    active: boolean,
    foreground: boolean,
    cwd: string | null,
    exiting?: boolean,
    place?: SessionTerminalPlace
  ): void;
  unregisterSlot(sessionId: string, node: HTMLDivElement): void;
  prewarm(sessionId: string): void;
  refresh(sessionId: string): void;
  release(sessionId: string): void;
  setParkingHost(node: HTMLDivElement | null): void;
}

const renderDefaultTerminalSurface: SessionTerminalSurfaceRenderer = ({
  sessionId,
  cwd,
  active,
  attachOnly,
  expanded,
  onToggleExpanded,
  place,
}) => (
  <ArrivedPanel kind="terminal" sessionId={sessionId}>
    <SessionTerminalTabs
      sessionId={sessionId}
      cwd={cwd}
      active={active}
      attachOnly={attachOnly}
      expanded={expanded}
      onToggleExpanded={onToggleExpanded}
      place={place}
    />
  </ArrivedPanel>
);

export function useSessionTerminalSurfaces(
  renderTerminalSurface: SessionTerminalSurfaceRenderer = renderDefaultTerminalSurface,
  disposeTerminalSurface: SessionTerminalSurfaceDisposer = disposeDefaultTerminalSurface
): SessionTerminalSurfaceController {
  const surfaces = useRef(new Map<string, TerminalSurface>());
  const parkingHost = useRef<HTMLDivElement | null>(null);

  const position = useCallback((surface: TerminalSurface): [HTMLDivElement, TerminalSurfaceSlot] | null => {
    const host = parkingHost.current;
    if (host && surface.container.parentElement !== host) {
      host.appendChild(surface.container);
    }
    const selected = preferredSurfaceSlot(surface.slots);
    const expanded = surface.expanded && selected?.[1].foreground === true;
    const rect = expandedSurfaceRect(selected?.[0], expanded, surface) ?? selected?.[0].getBoundingClientRect();
    surface.container.dataset.expanded = expanded ? 'true' : 'false';
    const visible = Boolean(selected && rect && rect.width >= 1 && rect.height >= 1);
    if (visible && rect) {
      placeFixedSurface(surface.container, rect, selected?.[0]);
      surface.container.dataset.parked = 'false';
      applySurfaceInteractivity(surface.container, selected?.[1].exiting !== true);
      syncExpandedSurfaceFlag();
      return selected;
    }
    surface.expanded = false;
    applySurfaceInteractivity(surface.container, false);
    surface.container.style.left = '-10000px';
    surface.container.style.top = '0';
    // Preserve the last visible grid while parked. Browser Use intentionally
    // takes a synthetic desktop viewport, but resizing a hidden PTY would send
    // a false SIGWINCH and restore the wrong row count on return.
    surface.container.dataset.parked = 'true';
    syncExpandedSurfaceFlag();
    return null;
  }, []);

  const destroySurface = useCallback((sessionId: string, surface: TerminalSurface) => {
    if (surfaces.current.get(sessionId) !== surface) return;
    surface.releaseQueued = false;
    expandedSurfaceRect(undefined, false, surface);
    unmountSurfaceRoot(surface.root);
    surface.container.remove();
    surfaces.current.delete(sessionId);
    syncExpandedSurfaceFlag();
  }, []);

  const commit = useCallback(
    (surface: TerminalSurface) => {
      const selected = position(surface);
      if (selected) surface.cwd = selected[1].cwd;
      if (!selected && !surface.warm) {
        if (!surface.releaseQueued) {
          surface.releaseQueued = true;
          queueMicrotask(() => {
            surface.releaseQueued = false;
            if (surfaces.current.get(surface.sessionId) !== surface) return;
            if (preferredSurfaceSlot(surface.slots) || surface.warm) return;
            destroySurface(surface.sessionId, surface);
          });
        }
        return;
      }
      surface.releaseQueued = false;
      // A closing sheet's slot keeps the terminal placed (its pixels) but not
      // active: no focus hold, no keys, no fits.
      const active = Boolean(selected) && selected?.[1].exiting !== true;
      const foreground = selected?.[1].foreground === true;
      renderSurfaceRoot(
        surface.root,
        renderTerminalSurface({
          sessionId: surface.sessionId,
          cwd: surface.cwd,
          active,
          foreground,
          parked: !selected,
          attachOnly: surface.warm,
          expanded: surface.expanded && foreground,
          onToggleExpanded: () => {
            surface.expanded = !surface.expanded;
            commit(surface);
          },
          place: selected?.[1].place,
        })
      );
    },
    [destroySurface, position, renderTerminalSurface]
  );

  const ensure = useCallback((sessionId: string, cwd: string | null) => {
    const existing = surfaces.current.get(sessionId);
    if (existing) {
      existing.cwd = cwd;
      return existing;
    }
    const container = document.createElement('div');
    container.className = 'session-terminal-surface-container';
    container.dataset.terminalSessionId = sessionId;
    const surface: TerminalSurface = {
      sessionId,
      cwd,
      warm: false,
      expanded: false,
      releaseQueued: false,
      header: null,
      container,
      root: createRoot(container),
      slots: new Map(),
    };
    surfaces.current.set(sessionId, surface);
    return surface;
  }, []);

  const registerSlot = useCallback(
    (
      sessionId: string,
      node: HTMLDivElement,
      active: boolean,
      foreground: boolean,
      cwd: string | null,
      exiting = false,
      place?: SessionTerminalPlace
    ) => {
      let surface = surfaces.current.get(sessionId);
      if (!surface && active) surface = ensure(sessionId, cwd);
      if (!surface) return;
      surface.slots.set(node, { active, foreground: foreground && !exiting, exiting, cwd, place });
      // The real open: from here its panes start or change shells as usual.
      if (active && !exiting) surface.warm = false;
      commit(surface);
    },
    [commit, ensure]
  );

  // A session's terminal root rendered parked before its dock opens (the
  // toggle's prewarm): its panes mount and draw off screen, attach-only, so
  // the opening frame only places the container. A root that already exists
  // is kept. Its output streams on unseen, so it has the time of an unseen page
  // from the last prewarm to be opened in.
  const prewarm = useCallback(
    (sessionId: string) => {
      const existing = surfaces.current.get(sessionId);
      if (existing && !existing.warm) return;
      const surface = existing ?? ensure(sessionId, null);
      clearTimeout(surface.warmEnd);
      surface.warmEnd = setTimeout(() => {
        if (!surface.warm || surfaces.current.get(sessionId) !== surface) return;
        surface.warm = false;
        commit(surface);
      }, UNSEEN_PAGE_MS);
      if (existing) return;
      surface.warm = true;
      commit(surface);
    },
    [commit, ensure]
  );

  const unregisterSlot = useCallback(
    (sessionId: string, node: HTMLDivElement) => {
      const surface = surfaces.current.get(sessionId);
      if (!surface) return;
      surface.slots.delete(node);
      if (surface.slots.size === 0) surface.warm = false;
      commit(surface);
    },
    [commit]
  );

  const refresh = useCallback(
    (sessionId: string) => {
      const surface = surfaces.current.get(sessionId);
      if (surface) commit(surface);
    },
    [commit]
  );

  const release = useCallback(
    (sessionId: string) => {
      const surface = surfaces.current.get(sessionId);
      if (surface) destroySurface(sessionId, surface);
      for (const terminalId of releaseSessionTerminalTabs(sessionId)) disposeTerminalSurface(terminalId);
    },
    [destroySurface, disposeTerminalSurface]
  );

  const setParkingHost = useCallback(
    (node: HTMLDivElement | null) => {
      parkingHost.current = node;
      for (const surface of surfaces.current.values()) commit(surface);
    },
    [commit]
  );

  useEffect(
    () => () => {
      const remaining = [...surfaces.current.values()];
      surfaces.current.clear();
      for (const surface of remaining) {
        expandedSurfaceRect(undefined, false, surface);
        surface.container.remove();
        queueMicrotask(() => unmountSurfaceRoot(surface.root));
      }
      syncExpandedSurfaceFlag();
    },
    []
  );

  return useMemo(
    () => ({
      registerSlot,
      unregisterSlot,
      prewarm,
      refresh,
      release,
      setParkingHost,
    }),
    [prewarm, refresh, registerSlot, release, setParkingHost, unregisterSlot]
  );
}

const SHELL_PREFETCH_DELAY_MS = 2_000;

/** A shown terminal asks for the detected shells, so its shell picker opens on a ready list; no terminal, no probe. */
function usePrefetchShellProfiles(): void {
  useEffect(() => {
    if (cachedShellProfiles() || !window.mixdogDesktop?.termProfiles) return undefined;
    const timer = window.setTimeout(() => void loadShellProfiles(), SHELL_PREFETCH_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, []);
}

export function SessionTerminalParkingHost({ controller }: { controller: SessionTerminalSurfaceController }) {
  return <div ref={controller.setParkingHost} className="session-terminal-parking-host" />;
}

export function SessionTerminalSlot({
  controller,
  sessionId,
  active,
  foreground,
  cwd,
  exiting = false,
  attachedLeafId,
  onOpenPath,
}: {
  controller: SessionTerminalSurfaceController;
  sessionId: string;
  active: boolean;
  foreground: boolean;
  cwd: string | null;
  exiting?: boolean;
  /** The pane whose side panel this slot stands in; absent in a dock. */
  attachedLeafId?: string;
  /** Opens a `path:line:column` the terminal links, in this slot's dock. */
  onOpenPath?(request: TerminalPathRequest): void;
}) {
  const slotRef = useRef<HTMLDivElement | null>(null);
  usePrefetchShellProfiles();
  const openPath = useRef(onOpenPath);
  openPath.current = onOpenPath;
  const opens = Boolean(onOpenPath);
  useEffect(() => {
    if (!active || !opens) return undefined;
    return registerTerminalPathOpener(sessionId, (request) => openPath.current?.(request));
  }, [active, opens, sessionId]);
  // The terminal draws in a React root of its own, where this tree's context does not reach.
  const arrangement = useSideViewArrangement();
  const place = useMemo(
    () => (arrangement ? { arrangement, attachedLeafId } : undefined),
    [arrangement, attachedLeafId]
  );
  useLayoutEffect(() => {
    const node = slotRef.current;
    if (!node) return undefined;
    controller.registerSlot(sessionId, node, active, foreground, cwd, exiting, place);
    return () => controller.unregisterSlot(sessionId, node);
  }, [active, controller, cwd, exiting, foreground, place, sessionId]);
  useSlotRemeasure(slotRef, active, controller, sessionId);
  return <div ref={slotRef} className="session-terminal-slot" data-terminal-session-id={sessionId} />;
}

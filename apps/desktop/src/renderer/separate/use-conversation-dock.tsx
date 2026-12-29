// The side dock of a conversation's own window as its strip, its links and the agent use it, before it is loaded too: what is
// asked of it meanwhile waits, and loads it.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';

import type { SeparateHandover, SeparatePanelKind, SeparatePart } from '../../shared/separate-window';
import { agentPoolStore, preloadAgentPool } from '../agent-activity-model';
import { isAgentChatSession } from '../agent-chat-mode';
import { OPEN_AGENT_PANEL_EVENT } from '../agent-panel-tab';
import type { useSessionCatalog } from '../app-session-catalog';
import { createAppSideViewDescriptors } from '../app-side-view-descriptors';
import { useBrowserFeatureInstalled } from '../browser-feature-install';
import { onBrowserPageRevealRequested, standBrowserPanel } from '../browser-page-request';
import { deferredModule, useDeferredModule } from '../deferred-module';
import type { PaneLeaf } from '../pane-layout';
import { useSessionPanelShown } from '../pane-side-dock-hooks';
import { agentChatStripGroups, codingStripGroups, paneRightGroupsFor } from '../routines-tile';
import { onTerminalRevealRequested } from '../terminal-command-request';
import { noteAgentTerminalRun } from '../terminal-run-notice';
import { useStableEvent } from '../use-stable-event';
import { onVisualizeRevealRequested } from '../visualize-store';
import { standVisualizePart } from '../visualize-windows';
import { useWorkbenchSideViewLayout, type WorkbenchSideViewId } from '../workbench-side-view-model';
import { arrivePanels, joinPanel, leavePanels } from './arrived-panels';
import type { DockControls, DockShown } from './conversation-dock';
import { type JoiningPanel, joiningIn } from './conversation-panels';
import { draftOf } from './draft-part';
import { focusPanelWindow, panelWindow } from './out-parts';
import { separateSelf } from './self';

const dockModule = deferredModule(() => import('./conversation-dock'));

/** What stands beside a conversation of its own; the other views are the main window's. */
const OFFERED: ReadonlySet<WorkbenchSideViewId> = new Set([
  'session-diff',
  'visualize',
  'browser',
  'terminal',
  'files',
  'routines',
  'room',
] as const);
const CLOSED: DockShown = { root: null, open: false };
const NO_VIEWS: readonly WorkbenchSideViewId[] = [];
const noop = (): void => undefined;

const isPanel = (view: WorkbenchSideViewId | SeparatePart['kind']): view is SeparatePanelKind =>
  view === 'terminal' || view === 'browser' || view === 'visualize';

function useOwnLayout() {
  const browser = useBrowserFeatureInstalled();
  const available = useMemo(() => [...OFFERED].filter((view) => browser || view !== 'browser'), [browser]);
  const { layout } = useWorkbenchSideViewLayout(available);
  const attached = layout.panel ?? NO_VIEWS;
  return { right: layout.right, attached, inPanel: useSessionPanelShown() && attached.length > 0 };
}

let gaveUp = false;
let panelsOf = '';
/** What came with the conversation; the panels of the one the window had before it are left. */
function arrive(owner: string, handover: SeparateHandover) {
  if (panelsOf && panelsOf !== owner) leavePanels();
  panelsOf = owner;
  return arrivePanels(handover);
}

/** Suspends until the dock is there for a conversation that comes with an open panel: it stands in the first frame. */
export function useDockAtOnce(owner: string, handover: SeparateHandover): void {
  const { inPanel } = useOwnLayout();
  if ((!inPanel && arrive(owner, handover).open === null) || dockModule.peek() || gaveUp) return;
  throw dockModule.load().catch(() => {
    gaveUp = true;
  });
}

/** The dock of the conversation the window has now, as far as it was asked for. */
function useDockOf(owner: string, handover: SeparateHandover) {
  const come = () => ({ owner, brought: handover, wanted: arrive(owner, handover).open !== null, shown: CLOSED });
  const [held, setHeld] = useState(come);
  let now = held;
  if (held.owner !== owner) {
    now = come();
    setHeld(now);
  }
  const want = useCallback(() => setHeld((current) => ({ ...current, wanted: true })), []);
  const onShown = useCallback((shown: DockShown) => setHeld((current) => ({ ...current, shown })), []);
  return { ...now, want, onShown };
}

export function useConversationDock({
  leaf,
  owner,
  handover,
  sessions,
  sessionsReady,
  registeredProjectPath,
  projectPath,
}: {
  leaf: PaneLeaf;
  /** The session, or the scope of a draft (draft-part.ts). */
  owner: string;
  handover: SeparateHandover;
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  sessionsReady: boolean;
  registeredProjectPath: (path: string) => string;
  /** The conversation's project; '' without one. */
  projectPath: string;
}) {
  const sessionId = draftOf(owner) ? '' : owner;
  const { right, attached, inPanel } = useOwnLayout();
  const { brought, wanted, shown, want, onShown } = useDockOf(owner, handover);
  const opened = wanted || inPanel;
  const module = useDeferredModule(dockModule, { load: opened });
  const controls = useRef<DockControls | null>(null);
  const waiting = useRef<((dock: DockControls) => void)[]>([]);
  const ask = useCallback(
    (request: (dock: DockControls) => void) => {
      if (controls.current) request(controls.current);
      else {
        waiting.current.push(request);
        want();
      }
    },
    [want]
  );
  const onControls = useCallback((dock: DockControls) => {
    controls.current = dock;
    for (const request of waiting.current.splice(0)) request(dock);
  }, []);

  useLayoutEffect(() => {
    const part = { kind: 'conversation', sessionId: owner } as const;
    const stops = [standVisualizePart(part), standBrowserPanel(part)];
    return () => {
      for (const stop of stops) stop();
      // Its dock goes in the same commit.
      controls.current = null;
      waiting.current = [];
    };
  }, [owner]);

  // The dock hears these itself once it is there.
  const whileAway = useStableEvent((request: (dock: DockControls) => void) => {
    if (!controls.current) ask(request);
  });
  // Whose sub-agent an asking session is.
  useEffect(() => preloadAgentPool(), []);
  const terminalRan = useStableEvent((request: Parameters<typeof noteAgentTerminalRun>[0]) => {
    if (controls.current) return;
    const pool = agentPoolStore(window.mixdogDesktop).getSnapshot() ?? [];
    noteAgentTerminalRun(request, sessionId ? [{ leafId: leaf.id, sessionId }] : [], leaf.id, { sessions, pool });
  });
  useEffect(() => {
    const openAgentPanel = (event: Event) => {
      const { detail } = event as CustomEvent<unknown>;
      whileAway(() => window.dispatchEvent(new CustomEvent(OPEN_AGENT_PANEL_EVENT, { detail })));
    };
    window.addEventListener(OPEN_AGENT_PANEL_EVENT, openAgentPanel);
    const stops = [
      onTerminalRevealRequested((id) => {
        if (!panelWindow('terminal', id)) whileAway((dock) => dock.revealTerminal(id));
      }),
      onVisualizeRevealRequested((id) => whileAway((dock) => dock.revealVisualize(id))),
      onBrowserPageRevealRequested((request) => whileAway((dock) => dock.revealBrowser(request))),
      window.mixdogDesktop?.onBrowserOpenRequested?.((request) => {
        if (request.hide !== true) whileAway((dock) => dock.browserAsked(request));
      }),
      window.mixdogDesktop?.onTerminalRunRequested?.(terminalRan),
      () => window.removeEventListener(OPEN_AGENT_PANEL_EVENT, openAgentPanel),
    ];
    return () => {
      for (const stop of stops) stop?.();
    };
  }, [terminalRan, whileAway]);

  const joins = useStableEvent((panel: JoiningPanel) => {
    ask((dock) => dock.mark(null));
    void joinPanel(panel).then(() => ask((dock) => dock.select(panel.part.kind)));
  });
  useEffect(() => {
    const panel = joiningIn(handover);
    if (panel) joins(panel);
  }, [handover, joins]);
  useEffect(() => {
    const self = separateSelf();
    if (!self) return undefined;
    const stops = [
      self.onPanel((part, given) => {
        if (part.kind === 'terminal' || part.kind === 'browser' || part.kind === 'visualize')
          joins({ part, handover: given });
      }),
      self.onHeld(({ kind }, point) => {
        // Also off again before the dock that was asked to mark it stands.
        if (point || controls.current || waiting.current.length)
          ask((dock) => dock.mark(point && isPanel(kind) ? kind : null));
      }),
    ];
    return () => {
      for (const stop of stops) stop();
    };
  }, [ask, joins]);

  const select = useCallback(
    (view: WorkbenchSideViewId) => {
      if (isPanel(view) && (!sessionId || focusPanelWindow(view, sessionId))) return;
      ask((dock) => dock.select(view));
    },
    [ask, sessionId]
  );
  const descriptors = useMemo(
    () =>
      createAppSideViewDescriptors(
        (view) =>
          void dockModule
            .load()
            .then((dock) => dock.prefetchSideView(view))
            .catch(noop),
        noop,
        noop
      ),
    []
  );
  const groups = paneRightGroupsFor(right, sessionId);
  // A look at a toggle loads it too.
  const Dock = opened ? module?.default : undefined;
  return {
    ask,
    select,
    descriptors,
    views: right,
    strip: {
      groups: isAgentChatSession(sessionId) ? agentChatStripGroups(groups) : codingStripGroups(groups),
      panelViews: attached,
      activeRoot: shown.root,
      dockOpen: shown.open,
    },
    /** Null until a panel was first opened: the conversation's own card is all that stands beside it. */
    dock: Dock ? (
      <Dock
        key={owner}
        leaf={leaf}
        owner={owner}
        handover={brought}
        offered={OFFERED}
        descriptors={descriptors}
        sessions={sessions}
        sessionsReady={sessionsReady}
        registeredProjectPath={registeredProjectPath}
        projectPath={projectPath}
        onControls={onControls}
        onShown={onShown}
      />
    ) : null,
  };
}

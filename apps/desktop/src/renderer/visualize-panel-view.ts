import { useSyncExternalStore } from 'react';
import type { VisualizePageLanding } from './visualize-page-memory';

/** What a panel shows beyond its tabs: the user's own choices, kept nowhere else than in the mounted panel. */
export interface VisualizePanelView {
  tabId: string;
  zoom: number;
  comment: boolean;
  elements: boolean;
  tweaks: boolean;
  problems: boolean;
  /** The tabs shown as their source. */
  source: string[];
}

interface StandingPanel {
  view(): VisualizePanelView;
  /** By page (visualizePageKey), where what no page script tells of stands now. */
  landings(): Map<string, VisualizePageLanding>;
  /** Pictures of the pages on screen, kept as their last ones. */
  picture(): Promise<void>;
  /** Silences what it shows. */
  rest(): void;
}

const standing = new Map<string, StandingPanel>();
/** Views that came from another window, until the panel they are for shows them. */
const arriving = new Map<string, VisualizePanelView>();
/** How often a session's panel came from another window: each time it is made anew, whatever stood in its place. */
const arrivals = new Map<string, number>();
const listeners = new Set<() => void>();

export function standVisualizePanel(sessionId: string, panel: StandingPanel): () => void {
  standing.set(sessionId, panel);
  return () => {
    if (standing.get(sessionId) === panel) standing.delete(sessionId);
  };
}

export const standingVisualizePanel = (sessionId: string): StandingPanel | undefined => standing.get(sessionId);

export function arriveVisualizePanel(sessionId: string, view: VisualizePanelView | undefined): void {
  if (view) arriving.set(sessionId, view);
  else arriving.delete(sessionId);
  arrivals.set(sessionId, (arrivals.get(sessionId) ?? 0) + 1);
  for (const listener of listeners) listener();
}

/** The view the session's panel came with, while that has not shown it: of tab `tabId`, when given. */
export function arrivingVisualizeView(sessionId: string, tabId?: string): VisualizePanelView | undefined {
  const view = arriving.get(sessionId);
  return tabId === undefined || view?.tabId === tabId ? view : undefined;
}

export function visualizePanelArrived(sessionId: string): void {
  arriving.delete(sessionId);
}

export function useVisualizeArrivals(sessionId: string): number {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => arrivals.get(sessionId) ?? 0,
    () => 0
  );
}

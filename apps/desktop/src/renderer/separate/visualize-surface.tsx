import { useLayoutEffect, useState } from 'react';

import type { SeparateHandover } from '../../shared/separate-window';
import type { VisualizeSessionState } from '../../shared/visualize';
import {
  takeVisualizeFeedback,
  type VisualizeFeedback,
  visualizeFeedbackFor,
  visualizeFeedbackPending,
} from '../visualize-feedback-store';
import { takeVisualizePages, type VisualizePagesTaken, visualizePagesOf } from '../visualize-page-memory';
import { arriveVisualizePanel, standingVisualizePanel, type VisualizePanelView } from '../visualize-panel-view';
import { setVisualizeSoloPane, visualizeSoloPanes } from '../visualize-solo-pane';
import {
  activateVisualizeTab,
  closeVisualizeTab,
  seedVisualizeState,
  takeVisualizePanelHold,
  visualizePanelHold,
  visualizeStateFor,
} from '../visualize-store';
import { takeVisualizeTweakValues, visualizeTweakValuesOf } from '../visualize-tweaks-store';
import { standVisualizePart, takeVisualizePartBack, type VisualizePart } from '../visualize-windows';
import { VisualizePane } from '../VisualizePane';
import type { SeparateReturn, SeparateSurface, SeparateSurfaceProps } from './surface';

interface VisualizeHandover {
  state: VisualizeSessionState;
  view?: VisualizePanelView;
  pages: VisualizePagesTaken;
  solo: Array<[tabId: string, index: number]>;
  tweaks: Array<[string, Record<string, string>]>;
  hold: { pick?: string; updated: string[] };
  feedback: VisualizeFeedback;
}

const moves = (part: VisualizePart) => (tabId: string) => !part.tabIds || part.tabIds.includes(tabId);

/** The parts this window stands for. */
const standing = new Set<VisualizePart>();

/** What comes back from its window stands where it was, and goes on by the user's press. */
const paused = ({ pages, ...taken }: VisualizePagesTaken): VisualizePagesTaken => ({
  ...taken,
  pages: pages.map(([key, record]) => {
    const media = record.landing?.media;
    return [key, media ? { ...record, landing: { ...record.landing, media: { ...media, playing: false } } } : record];
  }),
});

async function collect(part: VisualizePart): Promise<SeparateHandover> {
  const { sessionId } = part;
  const moved = moves(part);
  const panel = standingVisualizePanel(sessionId);
  // Collected from its own window, the part leaves it, which ends only once all of it is told.
  if (standing.size) panel?.rest();
  await panel?.picture();
  const view = panel?.view();
  const hold = visualizePanelHold(sessionId);
  const handover: VisualizeHandover = {
    state: visualizeStateFor(sessionId),
    // Of tabs taken out of a panel, the one it shows may stay behind: the first of them is shown then.
    ...(view && moved(view.tabId) ? { view } : {}),
    pages: visualizePagesOf(sessionId, moved, panel?.landings()),
    solo: visualizeSoloPanes(sessionId).filter(([tabId]) => moved(tabId)),
    tweaks: visualizeTweakValuesOf(sessionId).filter(([key]) => moved(key.split('\0')[1])),
    hold: {
      ...(hold.pick && moved(hold.pick) ? { pick: hold.pick } : {}),
      updated: hold.updated.filter(moved),
    },
    feedback: visualizeFeedbackFor(sessionId),
  };
  return { ...handover };
}

/** Puts back what the panel had; its next mount shows it, or the one that stands, made anew. */
function takeOver(part: VisualizePart, handover: SeparateHandover, stays = false): Partial<VisualizeHandover> {
  const { sessionId } = part;
  const moved = moves(part);
  const taken = handover as Partial<VisualizeHandover>;
  if (taken.pages) takeVisualizePages(taken.pages);
  const solo = new Map(taken.solo);
  for (const [tabId] of visualizeSoloPanes(sessionId))
    if (moved(tabId) && !solo.has(tabId)) setVisualizeSoloPane(sessionId, tabId, null);
  for (const [tabId, index] of solo) setVisualizeSoloPane(sessionId, tabId, index);
  takeVisualizeTweakValues(sessionId, taken.tweaks ?? [], moved);
  if (taken.state) seedVisualizeState(taken.state);
  if (taken.hold) takeVisualizePanelHold(sessionId, stays ? { updated: taken.hold.updated } : taken.hold);
  if (!stays) arriveVisualizePanel(sessionId, taken.view);
  return taken;
}

function restore(part: VisualizePart, handover: SeparateHandover, how: SeparateReturn = 'shown'): void {
  const { sessionId, tabIds } = part;
  // The panel here shows its other tabs all the while.
  const here = how === 'kept' && tabIds ? (standingVisualizePanel(sessionId)?.view().tabId ?? '') : '';
  if (here && visualizeStateFor(sessionId).active !== here) activateVisualizeTab(sessionId, here);
  takeVisualizePartBack(part);
  const { pages } = handover as Partial<VisualizeHandover>;
  takeOver(part, pages ? { ...handover, pages: paused(pages) } : handover, here !== '');
}

function end(part: VisualizePart): void {
  takeVisualizePartBack(part);
  for (const tabId of part.tabIds ?? []) closeVisualizeTab(part.sessionId, tabId);
}

function Surface({ part: given, handover, onClose }: SeparateSurfaceProps<VisualizePart>) {
  const [part] = useState(given);
  useState(() => {
    const { feedback } = takeOver(part, handover);
    if (feedback && visualizeFeedbackPending(feedback)) takeVisualizeFeedback(part.sessionId, feedback);
  });
  const [stood, setStood] = useState(false);
  useLayoutEffect(() => {
    const leave = standVisualizePart(part);
    standing.add(part);
    setStood(true);
    return () => {
      standing.delete(part);
      leave();
    };
  }, [part]);
  // The panel's first look at its tabs is at the ones that stand here.
  return stood ? <VisualizePane sessionId={part.sessionId} active onClose={onClose} /> : null;
}

export const visualizeSurface: SeparateSurface<VisualizePart> = {
  kind: 'visualize',
  Surface,
  collect,
  restore,
  end,
};

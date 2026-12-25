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
import { seedVisualizeState, takeVisualizePanelHold, visualizePanelHold, visualizeStateFor } from '../visualize-store';
import { takeVisualizeTweakValues, visualizeTweakValuesOf } from '../visualize-tweaks-store';
import {
  standVisualizePart,
  takeVisualizePartBack,
  tellVisualizeWindows,
  type VisualizePart,
} from '../visualize-windows';
import { VisualizePane } from '../VisualizePane';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';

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

async function collect(part: VisualizePart): Promise<SeparateHandover> {
  const { sessionId } = part;
  const moved = moves(part);
  const panel = standingVisualizePanel(sessionId);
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

/** Puts back what the panel had; its next mount shows it. */
function takeOver(part: VisualizePart, handover: SeparateHandover): Partial<VisualizeHandover> {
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
  if (taken.hold) takeVisualizePanelHold(sessionId, taken.hold);
  arriveVisualizePanel(sessionId, taken.view);
  return taken;
}

function restore(part: VisualizePart, handover: SeparateHandover): void {
  takeVisualizePartBack(part);
  takeOver(part, handover);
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
    setStood(true);
    return leave;
  }, [part]);
  const close = () => {
    if (!part.tabIds && visualizeStateFor(part.sessionId).tabs.length)
      tellVisualizeWindows({ type: 'closed', sessionId: part.sessionId });
    onClose();
  };
  // The panel's first look at its tabs is at the ones that stand here.
  return stood ? <VisualizePane sessionId={part.sessionId} active onClose={close} /> : null;
}

export const visualizeSurface: SeparateSurface<VisualizePart> = { kind: 'visualize', Surface, collect, restore };

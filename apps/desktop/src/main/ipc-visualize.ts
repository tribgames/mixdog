// Agent `visualize` tabs: the panel state, tab commands, pane text, panel
// size and the feedback, capture and gesture hand-offs.
import type { Shell } from 'electron';
import { DESKTOP_IPC } from '../shared/contract';
import { launchFile } from './file-launch';
import type { IpcHandle } from './ipc';
import {
  requiredVisualizeCaptureRect,
  requiredVisualizeGestureTarget,
  requiredVisualizePanelSize,
  requiredVisualizeTabCommand,
} from './ipc-validation';
import type { DesktopVisualize } from './visualize/host';
import type { VisualizeService } from './visualize/service';

type MaybePromise<T> = T | Promise<T>;

export type VisualizeIpcHost = Pick<VisualizeService, 'command' | 'paneText' | 'paneFile'> & {
  snapshot: () => MaybePromise<ReturnType<VisualizeService['snapshot']>>;
  setPanelSize: (...args: Parameters<VisualizeService['setPanelSize']>) => MaybePromise<void>;
} & Partial<Pick<VisualizeService, 'hydrateShown'>> &
  Partial<Pick<DesktopVisualize, 'attachFeedback' | 'captureRect' | 'consumeChoiceGesture'>>;

export function registerVisualizeIpc({
  handle,
  shell,
  visualize,
}: {
  handle: IpcHandle;
  shell: Pick<Shell, 'openPath'>;
  visualize?: VisualizeIpcHost;
}): void {
  handle(DESKTOP_IPC.visualizeState, async () => {
    if (!visualize) return [];
    await visualize.hydrateShown?.();
    return visualize.snapshot();
  });
  handle(DESKTOP_IPC.visualizeCommand, async (_event, command) =>
    visualize?.command(requiredVisualizeTabCommand(command))
  );
  handle(DESKTOP_IPC.visualizePaneText, async (_event, sessionId, tabId, index) => {
    if (!visualize) throw new Error('Visualize is unavailable.');
    const target = requiredVisualizeGestureTarget({ sessionId, tabId, pane: index });
    return visualize.paneText(target.sessionId, target.tabId, target.pane);
  });
  // The pane's source file through the editor's launch rules: a preview type
  // launches as there; anything else may be a script, so it asks first.
  handle(DESKTOP_IPC.visualizeOpenFile, async (_event, sessionId, tabId, index, confirmedPath) => {
    if (!visualize) throw new Error('Visualize is unavailable.');
    const target = requiredVisualizeGestureTarget({ sessionId, tabId, pane: index });
    const file = await visualize.paneFile(target.sessionId, target.tabId, target.pane);
    return launchFile(file, (path) => shell.openPath(path), confirmedPath, true);
  });
  handle(DESKTOP_IPC.visualizePanelSize, async (_event, size) => {
    await visualize?.setPanelSize(requiredVisualizePanelSize(size));
  });
  handle(DESKTOP_IPC.visualizeFeedbackAttach, async (_event, sessionId, tabId) => {
    const target = requiredVisualizeTabCommand({ sessionId, tabId, action: 'activate' });
    await visualize?.attachFeedback?.(target.sessionId, target.tabId);
  });
  handle(DESKTOP_IPC.visualizeCaptureRect, async (event, rect) => {
    if (!visualize?.captureRect) throw new Error('Visualize capture is unavailable.');
    return visualize.captureRect(requiredVisualizeCaptureRect(rect), event.sender);
  });
  handle(DESKTOP_IPC.visualizeSounding, async (event) => event.sender.isCurrentlyAudible());
  handle(
    DESKTOP_IPC.visualizeConsumeGesture,
    async (_event, target) => (await visualize?.consumeChoiceGesture?.(requiredVisualizeGestureTarget(target))) === true
  );
}

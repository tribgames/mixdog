// One in-process transfer for pane tabs, groups, and sessions. Native browser
// drag events own pointer tracking and edge auto-scroll; this module carries
// application-only metadata and forwards target-local drag lifecycle frames.
import type { WorkspaceSelection } from './nav-types';

const PANE_DRAG_MIME = 'application/x-mixdog-pane-drag';

export type PaneDragSession = {
  kind: 'tab' | 'group' | 'session';
  key: string;
  title: string;
  selection: WorkspaceSelection;
  /** Pane leaf id of the group the drag started in ("" = unknown). */
  sourceLeafId?: string;
  /** The bot a bot-row drag carries (bot-reorder.tsx matches on it). */
  botId?: string;
  /** Only a list may take this drag (a bot with no session yet): the pane
   *  workspace neither previews nor commits it, and `selection` is a stand-in. */
  reorderOnly?: boolean;
};

/** What follows the pointer: 'tab' paints the compact tab ghost, 'frame'
 *  carries a clone of the dragged item's own frame. */
type PaneDragImage = 'tab' | 'frame';

export type PaneDragFrame = PaneDragSession & {
  phase: 'move' | 'drop' | 'cancel';
  x: number;
  y: number;
  target: Element | null;
};

/** A listener returns false when the point it was shown takes no drop there. */
type PaneDragListener = (frame: PaneDragFrame) => unknown;

const listeners = new Set<PaneDragListener>();
let activeSession: PaneDragSession | null = null;
let settled = false;
let previewActive = false;
let sourceCleanup: (() => void) | null = null;
type PaneDragPoint = { x: number; y: number; target: Element | null };
let lastPoint: PaneDragPoint | null = null;
/** The last real point was refused: a synthetic point keeps that answer. */
let pointRefused = false;

function paneDragPoint(event: DragEvent): PaneDragPoint | null {
  const x = event.clientX;
  const y = event.clientY;
  // Chromium can emit a synthetic (0, 0) while crossing nested drag targets.
  // It is not a workspace coordinate and must not reverse the split preview.
  if (!Number.isFinite(x) || !Number.isFinite(y) || (x === 0 && y === 0)) return null;
  return {
    x,
    y,
    target: event.target instanceof Element ? event.target : null,
  };
}

function publishPaneDrag(frame: PaneDragFrame): boolean {
  let refused = false;
  for (const listener of [...listeners]) {
    try {
      if (listener(frame) === false) refused = true;
    } catch {
      // One consumer fault must not break the drag gesture.
    }
  }
  return !refused;
}

function resetPaneDrag(): void {
  const cleanup = sourceCleanup;
  activeSession = null;
  settled = false;
  previewActive = false;
  sourceCleanup = null;
  lastPoint = null;
  pointRefused = false;
  try {
    cleanup?.();
  } catch {
    // Source UI cleanup must not leak a completed global drag session.
  }
}

export function beginPaneDrag(
  event: DragEvent,
  session: PaneDragSession,
  dragImageContainer: HTMLElement,
  onFinish?: () => void,
  dragImage: PaneDragImage = 'tab'
): void {
  if (activeSession) finishPaneDrag();
  activeSession = session;
  settled = false;
  previewActive = false;
  sourceCleanup = onFinish ?? null;
  lastPoint = null;
  pointRefused = false;
  if (!event.dataTransfer) return;
  event.dataTransfer.effectAllowed = 'move';
  event.dataTransfer.setData(PANE_DRAG_MIME, session.key);
  event.dataTransfer.setData('text/plain', session.title);

  const sourceRect = dragImageContainer.getBoundingClientRect();
  if (dragImage === 'frame' && sourceRect.width > 0 && sourceRect.height > 0) {
    // The dragged item's own frame travels with the pointer. The clone stays in
    // the source's parent so every ancestor-scoped rule still paints it, and it
    // is grabbed at the exact point that picked it up.
    const frame = dragImageContainer.cloneNode(true) as HTMLElement;
    frame.classList.add('pane-native-drag-image', 'pane-drag-frame-image');
    frame.style.width = `${sourceRect.width}px`;
    frame.style.height = `${sourceRect.height}px`;
    (dragImageContainer.parentElement ?? document.body).appendChild(frame);
    event.dataTransfer.setDragImage(frame, event.clientX - sourceRect.left, event.clientY - sourceRect.top);
    window.setTimeout(() => frame.remove(), 0);
    return;
  }
  const ghost = document.createElement('div');
  ghost.className = 'workspace-tab-ghost pane-native-drag-image';
  ghost.textContent = session.title;
  (dragImageContainer.closest('.app-shell') ?? document.body).appendChild(ghost);
  event.dataTransfer.setDragImage(ghost, -10, -10);
  window.setTimeout(() => ghost.remove(), 0);
}

export function currentPaneDrag(): PaneDragSession | null {
  return activeSession;
}

export function movePaneDrag(event: DragEvent): boolean {
  const session = activeSession;
  if (!session || settled) return false;
  // A reorder-only drag is no pane drop: leaving dragover unclaimed refuses it.
  if (session.reorderOnly) {
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'none';
    return false;
  }
  const point = paneDragPoint(event);
  if (point) {
    lastPoint = point;
    previewActive = true;
    pointRefused = !publishPaneDrag({
      ...session,
      phase: 'move',
      x: point.x,
      y: point.y,
      target: point.target,
    });
  }
  // Claimed with "none" where no pane takes the drop: the OS shows its no-drop cursor, no drop
  // follows, and a text field under the point does not take the dragged title instead.
  event.preventDefault();
  if (event.dataTransfer) event.dataTransfer.dropEffect = pointRefused ? 'none' : 'move';
  return !pointRefused;
}

export function dropPaneDrag(event: DragEvent): boolean {
  const session = activeSession;
  if (!session || settled || session.reorderOnly) return false;
  event.preventDefault();
  const point = paneDragPoint(event) ?? lastPoint;
  if (!point) return false;
  settled = true;
  previewActive = false;
  publishPaneDrag({
    ...session,
    phase: 'drop',
    x: point.x,
    y: point.y,
    target: point.target,
  });
  resetPaneDrag();
  return true;
}

export function acceptPaneDrag(): boolean {
  if (!activeSession || settled) return false;
  cancelPaneDragPreview();
  settled = true;
  resetPaneDrag();
  return true;
}

export function cancelPaneDragPreview(): void {
  const session = activeSession;
  if (!session || !previewActive) return;
  previewActive = false;
  publishPaneDrag({
    ...session,
    phase: 'cancel',
    x: 0,
    y: 0,
    target: null,
  });
}

export function finishPaneDrag(): void {
  if (!settled) cancelPaneDragPreview();
  resetPaneDrag();
}

export function subscribePaneDrag(listener: PaneDragListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

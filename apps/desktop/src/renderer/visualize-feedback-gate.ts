import {
  sameRect,
  type VisualizeChoiceBy,
  type VisualizeFeedbackRect,
  type VisualizePageMeasure,
  type VisualizePagePick,
} from '../shared/visualize-feedback';

export const VISUALIZE_PICK_TTL_MS = 2_000;
const MAX_VISUALIZE_CAPTURES_IN_FLIGHT = 1;
/** How far (CSS px) the element may have moved since the pick and still be
 *  cropped where it was pinned. */
const VISUALIZE_CROP_DRIFT_PX = 1;

function randomId(): string {
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

export const visualizeRequestId = randomId;

/** One open pick request at a time; its answer is accepted once, in time. */
export function createVisualizePickGate(mint: () => string = randomId) {
  let open: { id: string; at: number } | null = null;
  return {
    /** Call only from a trusted click on the panel's Comment layer. */
    request(now: number): string {
      open = { id: mint(), at: now };
      return open.id;
    },
    accept(id: string, now: number): boolean {
      if (!open || open.id !== id || now - open.at > VISUALIZE_PICK_TTL_MS) return false;
      open = null;
      return true;
    },
    cancel(): void {
      open = null;
    },
  };
}

/** Whether a person stands behind a page's pick, by the page's word (`by`) and
 *  by what it cannot make up. Desktop: main spends one real gesture it saw in
 *  this pane; for a press main does not hear, this window is active and the
 *  pane has the focus, or there is a touchscreen: a finger on a page that
 *  cancels its press leaves the focus where it was. A client without main
 *  (paired phone, browser): its own activation, which a tap inside a frame
 *  gives the page above it too. One whose browser has no such API goes by the
 *  page's word: its card shows in the composer, and nothing is sent by itself. */
export async function consumeVisualizeChoiceGesture(
  target: { sessionId: string; tabId: string; pane: number },
  by: VisualizeChoiceBy,
  frame: HTMLIFrameElement
): Promise<boolean> {
  const active = navigator.userActivation?.isActive ?? true;
  const consume = globalThis.window?.mixdogDesktop?.visualizeConsumeGesture;
  if (!consume) return active && by !== 'script';
  const unheard = by === 'unheard' && active && (document.activeElement === frame || navigator.maxTouchPoints > 0);
  const spent = await consume(target).catch(() => false);
  return spent === true || unheard;
}

const drifted = (a: VisualizeFeedbackRect, b: VisualizeFeedbackRect): boolean =>
  Math.abs(a.x - b.x) > VISUALIZE_CROP_DRIFT_PX ||
  Math.abs(a.y - b.y) > VISUALIZE_CROP_DRIFT_PX ||
  Math.abs(a.width - b.width) > VISUALIZE_CROP_DRIFT_PX ||
  Math.abs(a.height - b.height) > VISUALIZE_CROP_DRIFT_PX;

/** What a crop may use: only the fresh answer's element box and masks, and
 *  only when that answer exists, names the same element, reports every secret
 *  field, and the element still sits where it was pinned. Null: no crop. */
export function visualizeFreshCrop(
  pinned: Pick<VisualizePagePick, 'selector' | 'view'>,
  fresh: VisualizePagePick | null
): { view: VisualizeFeedbackRect; masks: VisualizeFeedbackRect[] } | null {
  if (!fresh || fresh.masksOverflow || fresh.selector !== pinned.selector) return null;
  if (drifted(pinned.view, fresh.view)) return null;
  return { view: fresh.view, masks: fresh.masks };
}

const sameMasks = (a: VisualizeFeedbackRect[], b: VisualizeFeedbackRect[]): boolean =>
  a.length === b.length && a.every((mask, index) => sameRect(mask, b[index]));

/** A crop is kept only when the page answers again after the shot with
 *  exactly the element, boxes and secret-field masks it gave right before
 *  it: anything that changed (or no answer) may have changed what was shot. */
export function visualizeSameDescription(before: VisualizePagePick, after: VisualizePagePick | null): boolean {
  if (!after || after.masksOverflow || before.masksOverflow || after.selector !== before.selector) return false;
  if (!sameRect(after.view, before.view) || !sameRect(after.box, before.box)) return false;
  return sameMasks(after.masks, before.masks);
}

/** The same rule for a dragged HTML area: the page must report the same
 *  contents and exactly the same secret-field masks before and after the shot. */
export function visualizeSameMeasure(before: VisualizePageMeasure, after: VisualizePageMeasure | null): boolean {
  if (!after || after.masksOverflow || before.masksOverflow || after.count !== before.count) return false;
  return sameMasks(after.masks, before.masks);
}

let capturesInFlight = 0;
const slotWaiters = new Set<() => void>();

/** Claim a capture slot; false while one is already running. */
export function beginVisualizeCapture(): boolean {
  if (capturesInFlight >= MAX_VISUALIZE_CAPTURES_IN_FLIGHT) return false;
  capturesInFlight += 1;
  return true;
}

export function endVisualizeCapture(): void {
  capturesInFlight = Math.max(0, capturesInFlight - 1);
  const waiting = [...slotWaiters];
  slotWaiters.clear();
  for (const wake of waiting) wake();
}

/** A crop or thumbnail of a page is being taken. */
export function visualizeCaptureRunning(): boolean {
  return capturesInFlight > 0;
}

/** Wait for a capture slot and claim it. */
export async function claimVisualizeCapture(): Promise<void> {
  while (!beginVisualizeCapture()) await new Promise<void>((resolve) => slotWaiters.add(resolve));
}

export type ZoomKey = 'in' | 'out' | 'reset';
export interface ZoomPoint {
  x: number;
  y: number;
}
/** Wheel motion behind a zoom, when the sender has it (else a plain step). */
export interface ZoomWheel {
  deltaY: number;
  deltaMode: number;
}

export interface ZoomTarget {
  element: HTMLElement;
  /** A target that cannot zoom right now (content not loaded) is skipped. */
  enabled(): boolean;
  /** The pointer is over the target. */
  hovered(): boolean;
  /** `point` (window CSS px) anchors a pointer gesture; `wheel` carries its
   *  delta, `pinch` a two-finger pinch's scale factor since its last move. */
  command(input: ZoomKey, point?: ZoomPoint, wheel?: ZoomWheel, pinch?: number): void;
}

const targets = new Set<ZoomTarget>();

function zoomKeyInput(key: string): ZoomKey | null {
  if (key === '=' || key === '+') return 'in';
  if (key === '-' || key === '_') return 'out';
  if (key === '0') return 'reset';
  return null;
}

const enabledTargets = () => [...targets].filter((target) => target.enabled());

/** The innermost of `candidates`: a target nested in another (a viewer in a
 *  panel) is the one a gesture inside it belongs to. */
function innermost(candidates: ZoomTarget[]): ZoomTarget | undefined {
  return candidates.find(
    (target) => !candidates.some((other) => other !== target && target.element.contains(other.element))
  );
}

/** The target a keyboard zoom belongs to: focus decides, hover is the
 *  fallback; within either, the innermost target. */
function keyZoomTarget(): ZoomTarget | null {
  const live = enabledTargets();
  const active = document.activeElement;
  return (
    innermost(live.filter((target) => target.element.contains(active))) ??
    innermost(live.filter((target) => target.hovered())) ??
    null
  );
}

/** A zoom host (editor preview, Visualize panel) would take this zoom key now. */
export function zoomTargetClaimsKey(): boolean {
  return keyZoomTarget() !== null;
}

function onKeyDown(event: KeyboardEvent): void {
  if (event.defaultPrevented || (!event.ctrlKey && !event.metaKey)) return;
  const input = zoomKeyInput(event.key);
  if (!input) return;
  const target = keyZoomTarget();
  if (!target) return;
  event.preventDefault();
  target.command(input);
}

export function registerZoomTarget(target: ZoomTarget): () => void {
  if (targets.size === 0) document.addEventListener('keydown', onKeyDown);
  targets.add(target);
  return () => {
    targets.delete(target);
    if (targets.size === 0) document.removeEventListener('keydown', onKeyDown);
  };
}

/** A key a frame took that main forwarded: the focused target's. */
export function dispatchZoomKey(input: ZoomKey): void {
  keyZoomTarget()?.command(input);
}

/** A gesture made inside a frame at `point`: the target that frame is in. */
export function dispatchZoomAt(input: ZoomKey, point: ZoomPoint, wheel?: ZoomWheel, pinch?: number): void {
  const hit = document.elementFromPoint(point.x, point.y);
  const target = innermost(enabledTargets().filter((candidate) => candidate.element.contains(hit)));
  if (pinch === undefined) target?.command(input, point, wheel);
  else target?.command(input, point, wheel, pinch);
}

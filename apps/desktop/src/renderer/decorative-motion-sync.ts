/** Loops that step 60 times a second. A CSS animation starts on the display frame
 *  that mounted or resumed it, so anchoring every loop's start time to the timeline origin puts them on one 1/60 s grid: loops
 *  stepping apart each add their own 60 window frames a second on a faster screen. */
const DECORATIVE_LOOPS: ReadonlySet<string> = new Set([
  'live-activity-arc-flow',
  'live-activity-logo-spin',
  'live-activity-persistent-trace',
  'text-shimmer-window',
  'text-shimmer-window-copy',
  'spin',
  'composer-island-pulse',
  'turn-status-dot-hop',
  'mx-chat-typing',
  'mx-list-typing',
  'agent-room-blink',
]);

/** The phone's shimmer has no CSS animation (22-markdown.css): WebView re-evaluates a stepped mask animation every vsync. The mask
 *  position follows the step index written onto `--text-shimmer-step`. */
const SHIMMER_STEP = '--text-shimmer-step';

interface ShimmerMask {
  frames: number;
  stepMs: number;
  /** The step index last written; -1 before the first write. */
  step: number;
}

const maskGlints = new Map<Element, ShimmerMask | null>();
let maskTimer: ReturnType<typeof setTimeout> | undefined;

/** The cadence the glint's CSS declares, or `null` while it declares none (out
 *  of sight), pauses it (`animation-play-state`) or reduced motion hides it. The duration is read as a number: its
 *  serialized text keeps only six digits, which drift off the timeline's grid. */
function readShimmerMask(glint: Element): ShimmerMask | null {
  const style = glint.ownerDocument.defaultView?.getComputedStyle(glint);
  if (!style || style.display === 'none' || style.animationPlayState !== 'running') return null;
  const frames = Number(/steps\((\d+)/.exec(style.animationTimingFunction)?.[1]);
  const duration = (
    glint as unknown as { computedStyleMap(): { get(property: string): { value: number } | undefined } }
  )
    .computedStyleMap()
    .get('animation-duration')?.value;
  if (!(frames > 0) || !duration) return null;
  return { frames, stepMs: (duration * 1000) / frames, step: -1 };
}

/** Writes the step each driven glint is on at `now`, only where it changed.
 *  The index counts steps from the timeline's origin, where the locked CSS
 *  loops start: the shimmer stays on the running mark's beat. */
function writeShimmerMasks(now: number): void {
  for (const [glint, mask] of maskGlints) {
    if (!mask) continue;
    const step = Math.floor(now / mask.stepMs) % mask.frames;
    if (step === mask.step) continue;
    mask.step = step;
    (glint as HTMLElement).style.setProperty(SHIMMER_STEP, String(step));
  }
}

/** Wakes at the next step boundary of any driven glint; nothing between. */
function scheduleShimmerMasks(): void {
  clearTimeout(maskTimer);
  maskTimer = undefined;
  const now = performance.now();
  let next = Number.POSITIVE_INFINITY;
  for (const mask of maskGlints.values())
    if (mask) next = Math.min(next, (Math.floor(now / mask.stepMs) + 1) * mask.stepMs);
  if (next < Number.POSITIVE_INFINITY) maskTimer = setTimeout(tickShimmerMasks, next - now);
}

function tickShimmerMasks(): void {
  maskTimer = undefined;
  writeShimmerMasks(performance.now());
  scheduleShimmerMasks();
}

/** Re-reads which glints run: on the phone layout, those no pause rule holds.
 *  A resumed glint writes the step of the current time at once, so it lands on
 *  the beat, and a held one keeps its pose. */
function refreshShimmerMasks(): void {
  const [first] = maskGlints.keys();
  if (!first) return;
  const phone = first.ownerDocument.documentElement.hasAttribute('data-mixdog-mobile-tabs');
  const reads = [...maskGlints].map(([glint, previous]) => {
    const mask = phone ? readShimmerMask(glint) : null;
    if (mask && previous) mask.step = previous.step;
    return [glint, mask] as const;
  });
  for (const [glint, mask] of reads) maskGlints.set(glint, mask);
  writeShimmerMasks(performance.now());
  scheduleShimmerMasks();
}

/** Whether a changed element holds or covers a mounted glint. */
function coversShimmer(target: Element): boolean {
  for (const glint of maskGlints.keys()) if (target.contains(glint)) return true;
  return false;
}

/** The only elements the stylesheets run those loops on (their `animation`
 *  rules; decorative-motion-sync.test.mjs keeps the two in step): the arcs
 *  mark, its strip, the Persistent mark's strip, the shimmer glint (with its
 *  ::before copy), the status dots and pulses (the session rail's and the
 *  phone chat list's are ::before), and every spinner: ProgressSpinner's box,
 *  then the bare glyphs. The Server ports refresh icon is not one: it turns
 *  from its resting pose, which a locked start would jump away from. */
const DECORATIVE_LOOP_HOSTS = [
  '.live-activity-arcs',
  '.live-activity-arc-strip',
  '.persistent-glyph-trace',
  '[data-slot="text-shimmer-glint"]',
  '.turn-status-dots > span',
  '.mx-chat-dots > i',
  '.agent-chat-status[data-kind="running"]',
  '.agent-room-dots > i',
  '.composer-island-pulse',
  '.mx-bot-sent-dot',
  '.session-rail ul.composer-island-jobs .sidebar-resource-icon',
  '.spin',
  '.composer-notice-button-icon',
  '.sidebar-dialog-loading > svg',
  '.github-device-code-spinner',
].join(', ');

/** The attributes the loops' own rules read, below the root: a change of one starts a loop on an element that stays. */
const LOOP_STATES = ['data-state', 'data-kind', 'data-finished', 'data-reserved'];

/** The attributes below the root whose changes stop these loops or start them again (the CSS rules for loops out of
 *  sight): one that starts again needs its lock ahead of the paint. */
const MOTION_SIGNALS = [
  'data-offscreen',
  'data-conversation-parked',
  'data-parked',
  'data-retained',
  'data-surface-active',
];

/** Icons given `spin` while mounted. They turn from their resting pose, so their loop keeps the start it got: the clock's pose
 *  would be a jump. */
const fromRest = new WeakSet<Element>();

/** Whether a signal's current value stops the loops below it: only their start needs a lock. */
function signalHolds(target: Element, attribute: string): boolean {
  if (attribute === 'data-retained') return target.hasAttribute(attribute);
  if (attribute === 'data-surface-active') return target.getAttribute(attribute) === 'false';
  return target.getAttribute(attribute) === 'true';
}

/** Easing of the whole effect that keeps a loop's progress still between its 1/60 s steps. In every main frame Chromium restyles
 *  each element whose progress moved, also when the compositor runs the loop, and `animation-timing-function` acts per keyframe,
 *  after that check. `jump-both` puts step k of n at (k + 1) / (n + 1), strictly inside the CSS step k, so the CSS still picks
 *  every pose; k / n, on the edge between two, rounds into the wrong one. */
function stepEasing(timing: EffectTiming): string {
  return `steps(${Math.round((Number(timing.duration) * 60) / 1000)}, jump-both)`;
}

/** Steps the running decorative loops on `hosts` as a whole and phase-locks them to the timeline origin, except on an icon that
 *  turns from rest. A held loop is left alone: a start time would play it and detach it from its CSS play state for good. Every
 *  loop is read before any is written (a write invalidates style), and one document-wide `getAnimations` call serves all hosts
 *  (it collects every animation of the document). A loop on a host's pseudo-element reports the host as its target. */
function syncDecorativeLoops(hosts: ReadonlySet<Element>): void {
  const [first] = hosts;
  if (!first) return;
  const unlocked: Animation[] = [];
  const unstepped: { effect: AnimationEffect; easing: string }[] = [];
  for (const animation of first.ownerDocument.getAnimations()) {
    // Only CSS animations carry a name; transitions and script animations do not.
    if (!DECORATIVE_LOOPS.has((animation as CSSAnimation).animationName)) continue;
    const effect = animation.effect as KeyframeEffect | null;
    if (!effect?.target || !hosts.has(effect.target) || animation.playState !== 'running') continue;
    const timing = effect.getTiming();
    const easing = stepEasing(timing);
    if (timing.easing !== easing) unstepped.push({ effect, easing });
    if (animation.startTime !== 0 && !fromRest.has(effect.target)) unlocked.push(animation);
  }
  for (const { effect, easing } of unstepped) effect.updateTiming({ easing });
  for (const animation of unlocked) animation.startTime = 0;
}

/** Observes every loop host in the window. A size observation is delivered after a frame's layout and before its paint, the one
 *  point where a loop that starts in the frame exists and has not shown yet, also when a frame callback mounted it. All the
 *  hosts of a frame arrive in one call. It keeps no removed host alive. */
let boxes: ResizeObserver | undefined;

/** Locks the hosts in and under `element` before the next paint: a fresh observation always reports a host that has a box, and
 *  one without (`display: none`) reports when it gets one. */
function lockHosts(element: Element): void {
  const hosts = [...element.querySelectorAll(DECORATIVE_LOOP_HOSTS)];
  if (element.matches(DECORATIVE_LOOP_HOSTS)) hosts.push(element);
  for (const host of hosts) {
    boxes?.unobserve(host);
    boxes?.observe(host);
  }
}

/** Ref callback of the shimmer's glint, whose mask the phone steps from script. */
export function stepShimmerMask(glint: Element | null): (() => void) | undefined {
  if (!glint) return undefined;
  maskGlints.set(glint, null);
  return () => {
    // The last running glint leaving takes the pending timer with it.
    if (maskGlints.delete(glint)) scheduleShimmerMasks();
  };
}

/** React listens on every root and portal for every event it knows, `animationiteration` included, which nothing here
 *  handles. Once a document has heard of one such listener, Chromium runs a main-thread frame at each screen refresh of the
 *  last 40 ms of every iteration of every loop, though the compositor draws them. */
export function declineIterationEvents(): () => void {
  const elements = HTMLElement.prototype;
  const { addEventListener } = elements;
  elements.addEventListener = function (
    this: HTMLElement,
    type: string,
    listener: EventListenerOrEventListenerObject,
    options?: boolean | AddEventListenerOptions
  ) {
    if (type !== 'animationiteration') addEventListener.call(this, type, listener, options);
  };
  return () => {
    elements.addEventListener = addEventListener;
  };
}

/** Locks every decorative loop of the window before the first frame it paints: a mounted, moved or shown host, a changed state
 *  that starts a loop, the end of a pause (a resume raises no event), and a root mode change (it recreates loops page-wide).
 *  `animationstart` and the reduced-motion change, which Chromium reports a frame after the loops', catch any other start, except
 *  an icon's that turns from rest: nothing moves that one. Installed before the first React root (`declineIterationEvents`). */
export function installDecorativeMotionSync(root: HTMLElement = document.documentElement): () => void {
  const acceptIterationEvents = declineIterationEvents();
  boxes = new ResizeObserver((entries) => {
    const hosts = entries.map((entry) => entry.target).filter((host) => host.isConnected);
    syncDecorativeLoops(new Set(hosts));
    // Mounts and root modes reach the phone's shimmer here, ahead of the paint.
    refreshShimmerMasks();
  });
  const onStart = (event: AnimationEvent) => {
    if (DECORATIVE_LOOPS.has(event.animationName) && event.target instanceof Element) lockHosts(event.target);
  };
  const onRoot = () => {
    lockHosts(root);
    refreshShimmerMasks();
  };
  const changes = new MutationObserver((records) => {
    const targets = new Set<Element>();
    let shimmer = false;
    for (const { target, attributeName, oldValue, addedNodes } of records) {
      for (const node of addedNodes) if (node instanceof Element) targets.add(node);
      if (attributeName === null || !(target instanceof Element)) continue;
      if (attributeName === 'class') {
        if (target.matches('.spin') && !oldValue?.split(/\s+/).includes('spin')) fromRest.add(target);
        continue;
      }
      const pauses = MOTION_SIGNALS.includes(attributeName);
      // A pause stops the phone's shimmer writes as a resume restarts them;
      // only a signal above a mounted glint reads any style.
      if (pauses && !shimmer && coversShimmer(target)) shimmer = true;
      if (!pauses || !signalHolds(target, attributeName)) targets.add(target);
    }
    for (const target of targets) if (target.isConnected) lockHosts(target);
    if (shimmer) refreshShimmerMasks();
  });
  // The root's inline style holds only custom properties (viewport metrics,
  // skin values) that never create an animation, and it changes on every
  // resize and slider drag: those changes would only force style updates.
  const modes = new MutationObserver((records) => {
    if (records.some((record) => record.attributeName !== 'style')) onRoot();
  });
  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  root.addEventListener('animationstart', onStart, true);
  changes.observe(root, {
    childList: true,
    attributes: true,
    attributeFilter: [...MOTION_SIGNALS, ...LOOP_STATES, 'class'],
    attributeOldValue: true,
    subtree: true,
  });
  modes.observe(root, { attributes: true });
  reducedMotion.addEventListener('change', onRoot);
  lockHosts(root);
  return () => {
    acceptIterationEvents();
    boxes?.disconnect();
    boxes = undefined;
    clearTimeout(maskTimer);
    maskTimer = undefined;
    maskGlints.clear();
    root.removeEventListener('animationstart', onStart, true);
    changes.disconnect();
    modes.disconnect();
    reducedMotion.removeEventListener('change', onRoot);
  };
}

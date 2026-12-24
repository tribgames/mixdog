import { type RefObject, useEffect } from 'react';

import type { VisualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { registerIdleReclaim } from './idle-reclaim';
import { visualizeCaptureRunning } from './visualize-feedback-gate';
import { isBlankFrame } from './visualize-frame-size';

/** The page frames the window keeps, shown and unseen together: the shown page and the ones viewed just before it. Each is
 *  a document of its own with its scripts, tens of MB. Shown ones always stay, so a split that shows more keeps no other. */
const VISUALIZE_LIVE_FRAMES = 4;

/** How long a page nobody sees goes on before its frame goes: a look at another tab and back finds it as it was. Only the
 *  frame's end stops its scripts and timers; coming back later loads it again at its place, under its last picture. */
export const VISUALIZE_UNSEEN_MS = 10_000;

/** What the page in a frame says of itself (visualize-feedback.ts); it goes with the frame. */
interface FrameState {
  /** The user filled something in: all of it `told`, so it can be given back, or not. */
  filled?: 'told' | 'untold' | false;
  playing?: boolean;
  /** Its picture may differ from the last one kept. */
  changed?: boolean;
}
const frameStates = new WeakMap<HTMLIFrameElement, FrameState>();

export function noteVisualizeFrame(frame: HTMLIFrameElement | null, state: FrameState): void {
  if (frame) frameStates.set(frame, { ...frameStates.get(frame), ...state });
}

export function visualizeFrameState(frame: HTMLIFrameElement): FrameState {
  return frameStates.get(frame) ?? {};
}

/** Notes what a page says that decides whether it is held. */
export function noteVisualizePageMessage(frame: HTMLIFrameElement | null, message: VisualizeFeedbackPageMessage): void {
  if (message.type === 'filled') {
    noteVisualizeFrame(frame, { filled: message.held && (message.untold ? 'untold' : 'told'), changed: true });
  } else if (message.type === 'playing') noteVisualizeFrame(frame, { playing: message.on });
  else if (message.type === 'scrolled') noteVisualizeFrame(frame, { changed: true });
}

/** Whether a comment card open in `body` (each pane has its own) has text. */
export function holdsCommentText(body: HTMLElement | null): boolean {
  const notes = body?.querySelectorAll<HTMLTextAreaElement>('.visualize-region-note textarea') ?? [];
  return [...notes].some((note) => note.value.trim() !== '');
}

/** Why an unseen body keeps its pages: `work` goes on in them (a comment, a capture, something playing, a password half
 *  typed), or they hold what the user filled in, all of it remembered (visualize-page-memory.ts) should the cap need the frame. */
function heldBy(body: HTMLElement | null): 'work' | 'filled' | null {
  if (!body) return null;
  const frames = [...body.querySelectorAll('iframe')].map(visualizeFrameState);
  const media = [...body.querySelectorAll<HTMLMediaElement>('audio, video')];
  if (
    holdsCommentText(body) ||
    visualizeCaptureRunning() ||
    frames.some(({ playing, filled }) => playing || filled === 'untold') ||
    media.some((node) => !node.paused && !node.ended)
  )
    return 'work';
  return frames.some(({ filled }) => filled) ? 'filled' : null;
}

interface LiveBody {
  body: RefObject<HTMLElement | null>;
  seen: boolean;
  /** When it was last seen, in the order bodies went out of sight. */
  order: number;
  unload(): void;
}
const bodies = new Set<LiveBody>();
let unseenOrder = 0;

const framesIn = ({ body }: LiveBody): number =>
  [...(body.current?.querySelectorAll('iframe') ?? [])].filter((frame) => !isBlankFrame(frame)).length;

/** The Visualize page frames alive in the window. */
function visualizeLiveFrames(): number {
  let frames = 0;
  for (const entry of bodies) frames += framesIn(entry);
  return frames;
}

/** Lets unseen pages go, the longest unseen first and those the user filled in last, until the window keeps no more than
 *  its cap. Called as a frame is given its page, and as a page mounts or goes out of sight. */
export function enforceVisualizeFrameCap(): void {
  let over = visualizeLiveFrames() - VISUALIZE_LIVE_FRAMES;
  if (over <= 0) return;
  const rank = (entry: LiveBody) => (heldBy(entry.body.current) === 'filled' ? 1 : 0);
  const giving = [...bodies]
    .filter((entry) => !entry.seen && framesIn(entry) > 0 && heldBy(entry.body.current) !== 'work')
    .sort((a, b) => rank(a) - rank(b) || a.order - b.order);
  for (const entry of giving) {
    if (over <= 0) return;
    over -= framesIn(entry);
    entry.unload();
  }
}

registerIdleReclaim(() => {
  for (const entry of [...bodies]) if (!entry.seen && !heldBy(entry.body.current)) entry.unload();
});

/** Counts a tab body's frames toward the window's cap, and lets them go once it was not `seen` for `after`, at the next
 *  idle reclaim, or when the cap needs them. */
export function useUnseenRelease({
  body,
  seen,
  after,
  unload,
}: {
  body: RefObject<HTMLElement | null>;
  seen: boolean;
  after: number;
  unload(): void;
}): void {
  useEffect(() => {
    unseenOrder += 1;
    const entry: LiveBody = { body, seen, order: unseenOrder, unload };
    bodies.add(entry);
    enforceVisualizeFrameCap();
    let timer: ReturnType<typeof setTimeout> | undefined;
    // What holds a page (a sound, a text) tells no end of it here, so a held one is asked again after as long.
    const wait = () => {
      timer = setTimeout(() => (heldBy(body.current) ? wait() : unload()), after);
    };
    if (!seen) wait();
    return () => {
      clearTimeout(timer);
      bodies.delete(entry);
    };
  }, [body, seen, after, unload]);
}

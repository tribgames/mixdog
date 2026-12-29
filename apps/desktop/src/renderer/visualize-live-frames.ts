import { type RefObject, useEffect, useRef } from 'react';

import type { VisualizeFeedbackPageMessage } from '../shared/visualize-feedback';
import { visualizeCaptureRunning } from './visualize-feedback-gate';
import { noteWatchedFrame } from './unseen';
import { isBlankFrame } from './visualize-frame-size';

/** The page frames the window keeps, shown and unseen together: the shown page and the ones viewed just before it. Each is
 *  a document of its own with its scripts, tens of MB. Shown and held ones always stay. */
const VISUALIZE_LIVE_FRAMES = 4;

/** What the page in a frame says of itself (visualize-feedback.ts); it goes with the frame. */
interface FrameState {
  /** Its page script runs, so what the user leaves in it is told. */
  tells?: boolean;
  /** The user did something in it, for as long as it is there: its answer to a form is of his doing too. */
  used?: boolean;
  /** Something he had going was stopped as it went out of sight, and its place is not told (visualize-sound.ts). */
  untold?: boolean;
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

/** Notes what a page says that decides whether it is held, or seen. */
export function noteVisualizePageMessage(frame: HTMLIFrameElement | null, message: VisualizeFeedbackPageMessage): void {
  // `sounds`: another page starts in the frame.
  if (frame && (message.type === 'sounds' || message.type === 'media'))
    noteWatchedFrame(frame, message.type === 'media' && message.watched);
  if (message.type === 'ready') noteVisualizeFrame(frame, { tells: true });
  else if (message.type === 'used') noteVisualizeFrame(frame, { used: true, changed: true });
  else if (message.type === 'media') noteVisualizeFrame(frame, { untold: message.untold, changed: true });
  else if (message.type === 'scrolled') noteVisualizeFrame(frame, { changed: true });
}

/** Whether a comment card open in `body` (each pane has its own) has text. */
export function holdsCommentText(body: HTMLElement | null): boolean {
  const notes = body?.querySelectorAll<HTMLTextAreaElement>('.visualize-region-note textarea') ?? [];
  return [...notes].some((note) => note.value.trim() !== '');
}

/** Whether an unseen body keeps its pages, whatever the time or the cap: something in them could not be given back. A page
 *  the user did anything in is one: texts can be put back (visualize-page-memory.ts), what its scripts made of what he did
 *  cannot. So is a loaded page whose script does not tell. */
export function holdsVisualizePages(body: HTMLElement | null): boolean {
  if (!body) return false;
  if (holdsCommentText(body) || visualizeCaptureRunning()) return true;
  return [...body.querySelectorAll('iframe')].some((frame) => {
    const { tells, used, untold } = visualizeFrameState(frame);
    return used || untold || (!tells && 'visualizePage' in frame.dataset && !isBlankFrame(frame));
  });
}

interface LiveBody {
  body: RefObject<HTMLElement | null>;
  seen: boolean;
  /** When it was last seen, in the order bodies went out of sight. */
  order: number;
  held(): boolean | Promise<boolean>;
  release(): void;
  /** What came of asking its viewers. One that stays is not asked for the cap again: nobody changes it unseen. */
  asked?: 'waiting' | 'stays';
}
const bodies = new Set<LiveBody>();
let unseenOrder = 0;

const framesIn = ({ body }: LiveBody): number =>
  [...(body.current?.querySelectorAll('iframe') ?? [])].filter((frame) => !isBlankFrame(frame)).length;

/** Lets unseen pages go, the longest unseen first, until the window keeps no more than its cap. Called as a frame is given
 *  its page, and as a page mounts or goes out of sight. A body whose viewers are still to answer counts as gone; should it
 *  stay, the next one goes for it. */
export function enforceVisualizeFrameCap(): void {
  const counted = [...bodies].filter((entry) => entry.asked !== 'waiting');
  let over = counted.reduce((frames, entry) => frames + framesIn(entry), 0) - VISUALIZE_LIVE_FRAMES;
  const giving = counted
    .filter((entry) => !entry.seen && entry.asked !== 'stays' && framesIn(entry) > 0)
    .sort((a, b) => a.order - b.order);
  for (const entry of giving) {
    if (over <= 0) return;
    const held = entry.held();
    if (held === true) continue;
    over -= framesIn(entry);
    if (held === false) {
      entry.release();
      continue;
    }
    entry.asked = 'waiting';
    void held.then((stays) => {
      // Seen again meanwhile, or closed.
      if (!bodies.has(entry)) return;
      if (!stays) {
        entry.release();
        return;
      }
      entry.asked = 'stays';
      enforceVisualizeFrameCap();
    });
  }
}

/** Counts the frames of a tab body that `runs` pages toward the window's cap, which may let them go before their time
 *  (useUnseenRelease), unless they are `held`. */
export function useVisualizeFrameCap({
  body,
  seen,
  runs,
  held,
  release,
}: Pick<LiveBody, 'body' | 'seen' | 'held' | 'release'> & { runs: boolean }): void {
  const latest = useRef({ held, release });
  latest.current = { held, release };
  useEffect(() => {
    if (!runs) return undefined;
    unseenOrder += 1;
    const entry: LiveBody = {
      body,
      seen,
      order: unseenOrder,
      held: () => latest.current.held(),
      release: () => latest.current.release(),
    };
    bodies.add(entry);
    enforceVisualizeFrameCap();
    return () => void bodies.delete(entry);
  }, [body, seen, runs]);
}

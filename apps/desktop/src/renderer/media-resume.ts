import { type RefObject, useCallback, useEffect, useLayoutEffect, useReducer, useRef } from 'react';

import { subscribeMediaSession } from './remote-file-preview';
import { mediaLaneFailed, mediaLaneUrlStale } from './remote-media-lane';
import { watchedIn, windowSeen } from './unseen';

/** Where a shown media item was: kept while its element is dropped (nobody sees the page) or its stream URL replaced (a
 *  new media session after a reconnect, a renewed lease), so the next element of the same item goes on from there. */
interface Position {
  time: number;
  playing: boolean;
}

interface MediaResumeOptions {
  /** The item failed on a live URL in a way asking again will not mend (a lease that ended): resolve its URL again. A promise
   *  settles once the new URL is set, and the URL left unchanged by then is the item's own failure; a renewal that only schedules
   *  the resolve returns nothing. */
  // biome-ignore lint/suspicious/noConfusingVoidType: a renewal that only schedules the resolve is a plain `() => void`.
  renew?: () => Promise<unknown> | void;
  /** A failure that is the item's own: not a media session that ended, and not recovered automatically. */
  onError?: () => void;
  /** A player that leaves while the window is seen keeps its position too: its surface lets it go while nobody sees it. */
  keepPosition?: boolean;
}

const MAX_POSITIONS = 32;
const positions = new Map<string, Position>();
/** Mounted users of each identity: a position is forgotten only when the last one leaves while the window is seen. */
const held = new Map<string, number>();
/** Identities recovered automatically from a failure (asked again, or their URL resolved again), by how far the failing element had
 *  the item ({@link reachedOf}): until the user acts on the item or it plays on past there (`wireMediaResume`), no element of it is
 *  recovered automatically again. */
const recovered = new Map<string, number>();
const wired = new WeakMap<HTMLMediaElement, () => string>();

function remember(identity: string, position: Position): void {
  positions.delete(identity);
  positions.set(identity, position);
  while (positions.size > MAX_POSITIONS) positions.delete(positions.keys().next().value as string);
}

/** `identity` was recovered automatically, by how far the failing element had it: kept as far back as positions are,
 *  the oldest of those no mounted player shows let go first (an item failing again past that is recovered once more). */
function markRecovered(identity: string, reached: number): void {
  recovered.delete(identity);
  recovered.set(identity, reached);
  for (const item of recovered.keys()) {
    if (recovered.size <= MAX_POSITIONS) return;
    if (item !== identity && !held.has(item)) recovered.delete(item);
  }
}

function sourceOf(node: HTMLMediaElement): string {
  return node.getAttribute('src') || node.currentSrc || '';
}

/** `MediaError.MEDIA_ERR_NETWORK`: the stream was cut off on its way. */
const NETWORK_ERROR = 2;
/** `HTMLMediaElement.HAVE_METADATA`: below it, setting `currentTime` only sets where the source starts; the seek there (and its
 *  `seeking`) comes once the metadata does. */
const HAVE_METADATA = 1;

/** How far `node` had the item where it stands: the end of the buffered range around its position. A frame that failed to decode
 *  there was fetched, so it lies before that end; playing past it is playing past that frame. */
function reachedOf(node: HTMLMediaElement): number {
  let reached = Number.isFinite(node.currentTime) ? node.currentTime : 0;
  const ranges = node.buffered;
  for (let index = 0; index < (ranges?.length ?? 0); index += 1) {
    if (ranges.start(index) <= reached && reached <= ranges.end(index)) reached = Math.max(reached, ranges.end(index));
  }
  return reached;
}

/** The plays, pauses and seeks the page asked of an element for reasons of its own, each until its event comes: those events are
 *  not the user's. A claim only ever keeps an event from counting as the user's, so one whose event never comes can withhold a
 *  recovery, never cause one. */
interface PageActs {
  plays: Array<object>;
  pauses: number;
  seeks: number;
  /** A seek asked before the metadata: the browser makes it (one, to the last position asked) when the metadata comes. */
  startSeek: boolean;
}
const pageActs = new WeakMap<HTMLMediaElement, PageActs>();
function actsOf(node: HTMLMediaElement): PageActs {
  let acts = pageActs.get(node);
  if (!acts) {
    acts = { plays: [], pauses: 0, seeks: 0, startSeek: false };
    pageActs.set(node, acts);
  }
  return acts;
}

/** Plays `node` for the page, not the user (a resume after a new source). */
function pagePlay(node: HTMLMediaElement): void {
  const acts = actsOf(node);
  // Only a paused element fires `play`; one the browser refuses to play fires none, and its claim is dropped.
  const claim = node.paused ? {} : null;
  if (claim) acts.plays.push(claim);
  // Older engines answer `play()` with nothing instead of a promise.
  void Promise.resolve(node.play()).catch(() => {
    const index = claim ? acts.plays.indexOf(claim) : -1;
    if (index >= 0 && node.paused) acts.plays.splice(index, 1);
  });
}

/** Pauses `node` for the page, not the user (comment mode, the surface leaving): it does not count as the user's act. */
export function pageMediaPause(node: HTMLMediaElement): void {
  if (!node.paused) actsOf(node).pauses += 1;
  node.pause();
}

/** Pauses `node` as it goes out of sight: neither it nor the next element of its item plays on by itself. */
export function pageMediaRest(node: HTMLMediaElement): void {
  if (!node.paused) pageMediaPause(node);
  const identity = wired.get(node)?.();
  const position = identity === undefined ? undefined : positions.get(identity);
  if (identity !== undefined && position)
    remember(identity, { time: node.currentTime || position.time, playing: false });
}

/** Whether the item stands somewhere already: it was shown before, so its player does not start by itself. */
export function hasMediaPlace(identity: string): boolean {
  return positions.has(identity);
}

/** While it is not `seen`, a player rests, a play key notwithstanding, and stands where it was, paused, as it is seen again.
 *  Its surface takes its source away once it is no longer `kept` (useViewKept), and it lets go of its decoder. */
export function useUnseenMediaRest(node: RefObject<HTMLMediaElement | null>, seen: boolean, kept: boolean): void {
  useLayoutEffect(() => {
    const player = node.current;
    if (seen || !player) return undefined;
    const rest = () => pageMediaRest(player);
    rest();
    player.addEventListener('play', rest);
    return () => player.removeEventListener('play', rest);
  }, [node, seen]);
  useLayoutEffect(() => {
    const player = node.current;
    // Without its attribute the source stays loaded until the element is told to load again.
    if (!kept && player && !player.hasAttribute('src')) player.load();
  }, [node, kept]);
}

/** Moves `node` to `time` for the page, not the user (a capture, a restored position): it does not count as the user's act, at
 *  once or, asked before the metadata, when the browser makes it (a start at 0 is no seek). */
export function pageMediaSeek(node: HTMLMediaElement, time: number): void {
  const acts = actsOf(node);
  if (node.readyState >= HAVE_METADATA) acts.seeks += 1;
  else if (time > 0) acts.startSeek = true;
  node.currentTime = time;
}

/** The user pressed Retry on `identity`'s failure: its next failure may be recovered automatically again. */
export function mediaRetried(identity: string): void {
  recovered.delete(identity);
}

/**
 * Keeps `node`'s item playing across a change of its stream: the position (and whether it played) is restored when a new source
 * of the same item is ready, on this element or on the next one made for it. A failure on a URL whose media session ended waits
 * for the next session's URL. Any other failure is recovered automatically once: a stream cut off on its way is asked again as it
 * was, another has `renew` resolve the URL again (a lease that ended); what is left is `onError`.
 *
 * After that recovery the item is recovered automatically again only once the user acted on one of its players (a play, pause or
 * seek the page did not ask for itself; or Retry, {@link mediaRetried}), or one of them played on past all the failing element had
 * fetched: a file that does not decode at one place, its first frame included, never gets there. No load of a source counts: a
 * failure that recurs on each new source is recovered once and then shown, whichever element it is on.
 */
export function wireMediaResume(
  node: HTMLMediaElement,
  identity: () => string,
  options: () => MediaResumeOptions
): void {
  if (wired.has(node)) return;
  wired.set(node, identity);
  const acts = actsOf(node);
  let restoring = false;
  // The time of the last report of this element playing on by itself (no seek, no new source between), if any.
  let playedTo: number | undefined;
  // Whether this element played since its source was set: the first play of an `autoplay` element is the browser's.
  let playedSinceSource = false;
  const userActed = (): void => {
    recovered.delete(identity());
  };
  // A new source of the item: its position waits for the metadata, and an item that was playing asks for its source at once (one
  // with `preload="none"` would wait for a tap).
  const prepare = (): void => {
    const position = positions.get(identity());
    restoring = position !== undefined;
    if (position?.playing && sourceOf(node)) pagePlay(node);
  };
  const restore = (): void => {
    if (!restoring) return;
    restoring = false;
    const position = positions.get(identity());
    if (!position || position.time <= 0) return;
    if (!Number.isFinite(node.duration) || position.time < node.duration) pageMediaSeek(node, position.time);
    if (position.playing) pagePlay(node);
  };
  prepare();
  node.addEventListener('emptied', () => {
    playedTo = undefined;
    playedSinceSource = false;
    prepare();
  });
  node.addEventListener('seeking', () => {
    playedTo = undefined;
    if (acts.seeks > 0) acts.seeks -= 1;
    else if (acts.startSeek) acts.startSeek = false;
    else userActed();
  });
  node.addEventListener('loadedmetadata', restore);
  node.addEventListener('timeupdate', () => {
    if (node.paused || node.seeking) playedTo = undefined;
    else {
      const time = node.currentTime;
      const bar = recovered.get(identity());
      if (bar !== undefined && playedTo !== undefined && time > playedTo && time > bar) recovered.delete(identity());
      playedTo = time;
    }
    if (restoring || node.readyState < 1 || !sourceOf(node)) return;
    remember(identity(), { time: node.currentTime, playing: positions.get(identity())?.playing ?? !node.paused });
  });
  node.addEventListener('play', () => {
    const autoplayed = node.autoplay && !playedSinceSource;
    playedSinceSource = true;
    if (acts.plays.shift() === undefined && !autoplayed) userActed();
    // One stopped at once, out of sight, is not playing.
    remember(identity(), { time: positions.get(identity())?.time ?? node.currentTime, playing: !node.paused });
  });
  node.addEventListener('pause', () => {
    // A pause while nobody sees the window (the OS) is no choice of the user's. Neither is one at the end, or one a failure
    // brought.
    const own = acts.pauses > 0;
    if (own) acts.pauses -= 1;
    const seen = windowSeen() || watchedIn(node);
    const theirs = !own && seen && !node.ended && !node.error;
    if (theirs) userActed();
    const position = positions.get(identity());
    if (restoring || !position || !seen) return;
    remember(identity(), { ...position, playing: false });
  });
  node.addEventListener('ended', () => {
    positions.delete(identity());
  });
  node.addEventListener('error', () => {
    const failed = sourceOf(node);
    if (!failed || mediaLaneUrlStale(failed)) return;
    mediaLaneFailed(failed);
    const { renew, onError } = options();
    const item = identity();
    if (recovered.has(item)) {
      onError?.();
      return;
    }
    if (node.error?.code === NETWORK_ERROR) {
      markRecovered(item, reachedOf(node));
      node.load();
      return;
    }
    if (renew) {
      markRecovered(item, reachedOf(node));
      const renewing = renew();
      if (renewing) {
        void Promise.resolve(renewing)
          .catch(() => undefined)
          .then(() => {
            if (sourceOf(node) === failed) options().onError?.();
          });
      }
      return;
    }
    onError?.();
  });
}

/** {@link wireMediaResume} for the media elements one component shows `identity` in: pass `ref` to each. */
export function useMediaResume(
  identity: string,
  options: MediaResumeOptions = {}
): (node: HTMLMediaElement | null) => void {
  const identityRef = useRef(identity);
  identityRef.current = identity;
  const optionsRef = useRef(options);
  optionsRef.current = options;
  useEffect(() => {
    held.set(identity, (held.get(identity) ?? 0) + 1);
    return () => {
      const left = (held.get(identity) ?? 1) - 1;
      if (left > 0) held.set(identity, left);
      else held.delete(identity);
      // Closed in sight: the next open starts over. Dropped while nobody sees the window: kept for its return.
      if (!windowSeen() || optionsRef.current.keepPosition) return;
      queueMicrotask(() => {
        if (held.has(identity)) return;
        positions.delete(identity);
        recovered.delete(identity);
      });
    };
  }, [identity]);
  return useCallback((node: HTMLMediaElement | null) => {
    if (node)
      wireMediaResume(
        node,
        () => identityRef.current,
        () => optionsRef.current
      );
  }, []);
}

/**
 * `make()`'s URL for `key`, held across renders: made again only when there is none yet, or — with `renew` — when a new media
 * session came and the held one names a session that ended. A reconnect so changes no live URL and re-renders only the component
 * that held a dead one.
 */
export function useLaneUrl(key: string, make: () => string, renew = true): string {
  const held = useRef({ key: '', url: '' });
  const [, remake] = useReducer((count: number) => count + 1, 0);
  if (held.current.key !== key || !held.current.url) held.current = { key, url: make() };
  useEffect(() => {
    if (!renew) return undefined;
    return subscribeMediaSession(() => {
      if (held.current.url && !mediaLaneUrlStale(held.current.url)) return;
      held.current = { key: '', url: '' };
      remake();
    });
  }, [renew]);
  return held.current.url;
}

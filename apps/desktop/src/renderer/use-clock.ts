import { type RefObject, useEffect, useState, useSyncExternalStore } from 'react';
import { useConversationCovered } from './conversation-cover';
import { useSurfaceActive } from './surface-activity';

type Ticker = {
  tick(now: number): void;
  /** Where its time is written; without one it counts as in sight. */
  place?: RefObject<Element | null>;
};

const tickers = new Set<Ticker>();
/** The tickers their last tick passed over, their place being out of sight. */
const owed = new Set<Ticker>();
let timer = 0;
/** What the browser last said of each place: told as the layout it makes anyway changes, so a second measures none. */
const reported = new WeakMap<Element, boolean>();
let observer: IntersectionObserver | undefined;

function watchPlace(place: Element): () => void {
  if (typeof IntersectionObserver !== 'function') return () => undefined;
  observer ??= new IntersectionObserver((entries) => {
    for (const { target, isIntersecting } of entries) reported.set(target, isIntersecting);
    if (entries.some((entry) => entry.isIntersecting)) catchUpClocks();
  });
  observer.observe(place);
  return () => {
    observer?.unobserve(place);
    reported.delete(place);
  };
}

/** An ancestor's box where it scrolls its content, null where it does not; `fixed` ends the walk up. */
type Ancestor = { box: DOMRect | null; fixed: boolean };

function readAncestor(element: Element): Ancestor {
  const style = getComputedStyle(element);
  return {
    box: /auto|scroll/.test(style.overflowY) ? element.getBoundingClientRect() : null,
    fixed: style.position === 'fixed',
  };
}

/** Whether `place` is drawn and inside every list that scrolls it. */
function inSight(place: Element, ancestors: Map<Element, Ancestor>): boolean {
  if (place.checkVisibility?.() === false) return false;
  const { top, bottom } = place.getBoundingClientRect();
  for (let node = place.parentElement; node; node = node.parentElement) {
    let ancestor = ancestors.get(node);
    if (!ancestor) {
      ancestor = readAncestor(node);
      ancestors.set(node, ancestor);
    }
    const { box, fixed } = ancestor;
    if (box && (bottom < box.top || top > box.bottom)) return false;
    if (fixed) return true;
  }
  return true;
}

function tickInSight(due: ReadonlySet<Ticker>): void {
  const now = Date.now();
  const ancestors = new Map<Element, Ancestor>();
  for (const ticker of [...due]) {
    const place = ticker.place?.current;
    if (place && !((due === tickers ? reported.get(place) : undefined) ?? inSight(place, ancestors))) {
      owed.add(ticker);
    } else {
      owed.delete(ticker);
      ticker.tick(now);
    }
  }
  watchSight();
}

/** Gives the times that came into sight since their last tick the present one, without waiting for the next. */
export function catchUpClocks(): void {
  if (owed.size > 0) tickInSight(owed);
}

function watchSight(): void {
  const change = owed.size > 0 ? 'addEventListener' : 'removeEventListener';
  document[change]('scroll', catchUpClocks, { capture: true, passive: true });
  window[change]('resize', catchUpClocks);
}

function subscribeSecond(ticker: Ticker): () => void {
  tickers.add(ticker);
  if (!timer) timer = window.setInterval(() => tickInSight(tickers), 1_000);
  const place = ticker.place?.current;
  const unwatch = place ? watchPlace(place) : undefined;
  return () => {
    unwatch?.();
    tickers.delete(ticker);
    if (owed.delete(ticker)) watchSight();
    if (tickers.size > 0 || !timer) return;
    window.clearInterval(timer);
    timer = 0;
  };
}

// A phone's page that comes back can leave its visibilitychange out; pageshow or focus then says so.
function subscribeDocumentShown(listener: () => void): () => void {
  document.addEventListener('visibilitychange', listener);
  window.addEventListener('pageshow', listener);
  window.addEventListener('focus', listener);
  return () => {
    document.removeEventListener('visibilitychange', listener);
    window.removeEventListener('pageshow', listener);
    window.removeEventListener('focus', listener);
  };
}

const unwatched = () => () => undefined;

/** `active` and on screen: not in a hidden document, inside a retained or parked surface, nor in a conversation a phone
 *  sheet covers. */
function useShownWhile(active: boolean): boolean {
  const surfaceActive = useSurfaceActive();
  const wanted = active && surfaceActive;
  const covered = useConversationCovered(wanted);
  const documentShown = useSyncExternalStore(
    wanted ? subscribeDocumentShown : unwatched,
    () => !wanted || document.visibilityState !== 'hidden',
    () => true
  );
  return wanted && !covered && documentShown;
}

/** The time last set, and the present one in the very render `running` begins in. */
function useCaughtUpClock(running: boolean): [number, (now: number) => void] {
  const [clock, setClock] = useState(() => Date.now());
  const [ran, setRan] = useState(running);
  if (ran !== running) {
    setRan(running);
    if (running) setClock(Date.now());
  }
  return [clock, setClock];
}

/** Wall-clock milliseconds that tick once a second only while `active` and on screen (useShownWhile), so an idle or
 *  hidden surface costs no timers; shown again, it catches up in that same render. With `place`, the element the time
 *  is written in, a tick also passes over it while a list has it scrolled out of sight. Only the component calling it
 *  re-renders. */
export function useClock(active: boolean, place?: RefObject<Element | null>): number {
  const ticking = useShownWhile(active);
  const [clock, setClock] = useCaughtUpClock(ticking);
  useEffect(() => (ticking ? subscribeSecond({ tick: setClock, place }) : undefined), [ticking, place, setClock]);
  return clock;
}

/** A timer stands still while the computer sleeps: a longer wait is cut, so that a wake is noticed within this. */
const LONGEST_WAIT_MS = 60_000;

/** Wall-clock milliseconds for a text that seldom changes: renewed when `next(clock)`, the time of its next change,
 *  has come (null: it changes no more), only while `active` and on screen, as useClock. */
export function useClockForNext(active: boolean, next: (clock: number) => number | null): number {
  const waiting = useShownWhile(active);
  const [clock, setClock] = useCaughtUpClock(waiting);
  const at = waiting ? next(clock) : null;
  useEffect(() => {
    if (at === null) return undefined;
    let wait = 0;
    const check = () => {
      const now = Date.now();
      if (now >= at) setClock(now);
      else wait = window.setTimeout(check, Math.min(at - now, LONGEST_WAIT_MS));
    };
    check();
    return () => window.clearTimeout(wait);
  }, [at, setClock]);
  return clock;
}

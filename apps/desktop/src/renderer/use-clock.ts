import { useEffect, useState } from 'react';
import { useConversationCovered } from './conversation-cover';
import { useSurfaceActive } from './surface-activity';

const tickers = new Set<(now: number) => void>();
let timer = 0;

function subscribeSecond(listener: (now: number) => void): () => void {
  tickers.add(listener);
  if (!timer) {
    timer = window.setInterval(() => {
      const now = Date.now();
      for (const tick of [...tickers]) tick(now);
    }, 1_000);
  }
  return () => {
    tickers.delete(listener);
    if (tickers.size > 0 || !timer) return;
    window.clearInterval(timer);
    timer = 0;
  };
}

/** Wall-clock milliseconds that tick once a second only while `active` and
 *  on screen (not inside a retained or parked surface, nor in a conversation a
 *  phone sheet covers), so an idle or hidden surface costs no timers; shown
 *  again, it catches up in that same render. Only the component calling it
 *  re-renders. */
export function useClock(active: boolean): number {
  const [clock, setClock] = useState(() => Date.now());
  const surfaceActive = useSurfaceActive();
  const wanted = active && surfaceActive;
  const covered = useConversationCovered(wanted);
  const ticking = wanted && !covered;
  const [ticked, setTicked] = useState(ticking);
  if (ticked !== ticking) {
    setTicked(ticking);
    if (ticking) setClock(Date.now());
  }
  useEffect(() => (ticking ? subscribeSecond(setClock) : undefined), [ticking]);
  return clock;
}

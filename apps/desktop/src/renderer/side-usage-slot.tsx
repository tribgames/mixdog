// Where the attached usage list draws. The activity rail draws it: its button, its popup and this list are one view of
// the same preferences.
import { useLayoutEffect, useRef, useSyncExternalStore } from 'react';

type UsageSlot = { element: HTMLElement | null; active: boolean };

const CLOSED: UsageSlot = { element: null, active: false };
let slot = CLOSED;
const listeners = new Set<() => void>();

function publish(next: UsageSlot): void {
  if (next.element === slot.element && next.active === slot.active) return;
  slot = next;
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

const currentSlot = () => slot;

export function useSideUsageSlot(): UsageSlot {
  return useSyncExternalStore(subscribe, currentSlot, () => CLOSED);
}

/** `active`: the side it stands on is on screen. */
export function SideUsageSlot({ active }: { active: boolean }) {
  const ref = useRef<HTMLDivElement | null>(null);
  useLayoutEffect(() => {
    const element = ref.current;
    publish({ element, active });
  }, [active]);
  useLayoutEffect(() => {
    const element = ref.current;
    return () => {
      if (slot.element === element) publish(CLOSED);
    };
  }, []);
  return <div ref={ref} className="side-usage-slot" />;
}

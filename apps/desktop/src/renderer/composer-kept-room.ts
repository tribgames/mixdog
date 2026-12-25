import { type RefObject, useLayoutEffect, useRef, useState } from 'react';
import { isDraftPromotion } from './composer-draft';
import type { ComposerLayout } from './composer-layout';

interface Drawn {
  /** The new task or the conversation the composer belongs to. */
  scope: string;
  draft: boolean;
  /** Its field has two rows. */
  card: boolean;
}
interface Kept {
  scope: string;
  layout: ComposerLayout;
  card: boolean;
  foot: number;
}

/** How far over the dock's foot the field's text ends. */
function footOf(field: HTMLElement): number {
  const dock = field.closest('.composer-region') ?? field;
  const end = field.getBoundingClientRect().bottom - Number.parseFloat(getComputedStyle(field).paddingBottom);
  return dock.getBoundingClientRect().bottom - end;
}

/** What a new task has more of from its text down than the conversation its first message opens: the conversation keeps
 *  it, as an empty row of the field and as `room` under everything, until it has been off screen or is arranged anew.
 *  `on`: on a phone, and on screen. */
export function useKeptRoom(
  field: RefObject<HTMLElement | null>,
  drawn: Drawn,
  layout: ComposerLayout,
  on: boolean
): { kept: boolean; card: boolean; room: RefObject<HTMLDivElement | null> } {
  const { scope, draft, card } = drawn;
  const last = useRef(drawn);
  const room = useRef<HTMLDivElement>(null);
  const [stored, setKept] = useState<Kept | null>(null);
  let kept = on && stored?.scope === scope && stored.layout === layout ? stored : null;
  const { current: before } = last;
  // The page still shows the new task: only now can it be measured.
  if (on && !kept && field.current && before.draft && !draft && isDraftPromotion(before.scope, scope)) {
    kept = { scope, layout, card: before.card, foot: footOf(field.current) };
    setKept(kept);
  } else if (stored && !kept) setKept(null);
  useLayoutEffect(() => {
    last.current = { scope, draft, card };
  }, [scope, draft, card]);
  useLayoutEffect(() => {
    if (kept && room.current && field.current)
      room.current.style.height = `${Math.max(0, kept.foot - footOf(field.current))}px`;
  }, [kept, field]);
  return { kept: kept !== null, card: kept?.card ?? false, room };
}

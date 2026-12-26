import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

/** Sent from a disclosure the reader opens or closes inside a transcript, before its size changes: the transcript keeps
 *  the toggled row where it is on screen while the change lands. The transcript sets `release`; the disclosure calls it
 *  once its change has landed. `overRows`: what it opens are rows of the transcript, which go on easing after that. */
export const TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT = 'mixdog:transcript-disclosure-toggle';

export type TranscriptDisclosureToggle = { opening: boolean; overRows?: boolean; release?: () => void };

/** Announces a reader's toggle from `element`; returns what says, once, that the toggle's change has landed. */
export function announceDisclosureToggle(element: Element | null, opening: boolean, overRows = false): () => void {
  const detail: TranscriptDisclosureToggle = { opening, overRows };
  element?.dispatchEvent(new window.CustomEvent(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, { bubbles: true, detail }));
  let landed = false;
  return () => {
    if (landed) return;
    landed = true;
    detail.release?.();
  };
}

/** A closed-at-first disclosure whose toggles are announced from `ref`'s element and land with the commit that
 *  applies them, so a transcript keeps that element where it is on screen. */
export function useAnnouncedDisclosure(ref: RefObject<Element | null>): [boolean, () => void] {
  const [open, setOpen] = useState(false);
  const openRef = useRef(open);
  openRef.current = open;
  const landing = useRef<(() => void) | null>(null);
  const land = useCallback(() => {
    const landed = landing.current;
    landing.current = null;
    landed?.();
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each change of `open` is a toggle landing
  useLayoutEffect(land, [open, land]);
  useEffect(() => land, [land]);
  const toggle = useCallback(() => {
    land();
    landing.current = announceDisclosureToggle(ref.current, !openRef.current);
    setOpen((value) => !value);
  }, [land, ref]);
  return [open, toggle];
}

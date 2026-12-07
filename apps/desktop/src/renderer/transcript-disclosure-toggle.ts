/** Sent from a disclosure the reader opens or closes inside a transcript, before its size changes: the transcript keeps
 *  the toggled row where it is on screen while the change lands. The transcript sets `release`; the disclosure calls it
 *  once its change has landed. */
export const TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT = 'mixdog:transcript-disclosure-toggle';

export type TranscriptDisclosureToggle = { opening: boolean; release?: () => void };

/** Announces a reader's toggle from `element`; returns what says, once, that the toggle's change has landed. */
export function announceDisclosureToggle(element: Element | null, opening: boolean): () => void {
  const detail: TranscriptDisclosureToggle = { opening };
  element?.dispatchEvent(new window.CustomEvent(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, { bubbles: true, detail }));
  let landed = false;
  return () => {
    if (landed) return;
    landed = true;
    detail.release?.();
  };
}

import { createContext, useContext } from 'react';

/** Commits a change the reader asked for from `point` (a control that outlives the change), keeping it where they saw
 *  it on screen as far as the scroll range allows. `still`: nobody asked for it, so nothing in view may move or glide,
 *  at the end of the conversation too; it reads where on screen the line kept stands, in `point`. */
export type KeepReadingPoint = (point: Element, commit: () => void, still?: () => number) => void;

export const ReadingPointContext = createContext<KeepReadingPoint>((_point, commit) => commit());

export function useKeepReadingPoint(): KeepReadingPoint {
  return useContext(ReadingPointContext);
}

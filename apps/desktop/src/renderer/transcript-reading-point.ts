import { createContext, useContext } from 'react';

/** Commits a change the reader asked for from `point` (a control that outlives the change), keeping it where they saw
 *  it on screen as far as the scroll range allows. */
export type KeepReadingPoint = (point: Element, commit: () => void) => void;

export const ReadingPointContext = createContext<KeepReadingPoint>((_point, commit) => commit());

export function useKeepReadingPoint(): KeepReadingPoint {
  return useContext(ReadingPointContext);
}

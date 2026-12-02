import { useCallback, useRef } from 'react';

/** What the reader did lately, as the scroll judgement needs it. Timestamps are Date.now() values; 0 is "never". */
export type FollowSignals = {
  wheelUpAt: number;
  keyUpAt: number;
  /** A press on the scrollbar's track is held. */
  barPressed: boolean;
  /** A selection drag is autoscrolling the transcript up. */
  selectUp: boolean;
  /** A finger lifted from above the end. */
  touchEndUpAt: number;
  /** The last offset change was the reader's way back near the end (`moveArrivesNearEnd`). */
  arrived: boolean;
  /** Bottom arrival happened while holding a scrollbar/touch gesture so streaming growth before release still pins. */
  heldArrival: boolean;
  /** The scrollTop where the reader arrived at the bottom. */
  arrivedTop: number | null;
  touchStartTop: number;
  touchStartX: number;
  touchStartY: number;
  touchStartWriteAt: number;
  /** The finger travelled up or down beyond a tap. */
  touchMoved: boolean;
  /** The finger's last move dragged the transcript toward older rows. */
  touchDragsUp: boolean;
  touchScrolled: boolean;
};

function freshSignals(): FollowSignals {
  return {
    wheelUpAt: 0,
    keyUpAt: 0,
    barPressed: false,
    selectUp: false,
    touchEndUpAt: 0,
    arrived: false,
    heldArrival: false,
    arrivedTop: null,
    touchStartTop: 0,
    touchStartX: 0,
    touchStartY: 0,
    touchStartWriteAt: 0,
    touchMoved: false,
    touchDragsUp: false,
    touchScrolled: false,
  };
}

/** The reader-input signals consulted by the scroll judge. Press lifecycles are owned by `useTranscriptFollow`. */
export function useFollowSignals() {
  const signals = useRef<FollowSignals>(freshSignals());

  const reset = useCallback(() => {
    signals.current = freshSignals();
  }, []);

  return { signals, reset };
}

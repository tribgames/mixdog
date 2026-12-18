import { useLayoutEffect, useRef } from 'react';

/** Follow re-arming around session entry, explicit history resets and
 *  no-overflow commits. Returns whether the virtual timeline should anchor to the bottom. */
export function useConversationFollowEffects({
  armFollow,
  following,
  hasNewer = false,
  checkOverflow = true,
  scrollToEndRef,
  transcriptRows,
  transcriptSessionKey,
  viewport,
  windowGeneration,
}: {
  armFollow: () => void;
  following: boolean;
  /** Newer history rows exist below the shown stretch, so fitting the viewport does not mean standing at the live end. */
  hasNewer?: boolean;
  /** An unmounted list or a reader still being placed cannot tell us the transcript fits. */
  checkOverflow?: boolean;
  scrollToEndRef: { current: (behavior?: ScrollBehavior) => void };
  /** The transcript's generation (`transcriptGeneration`), when known. */
  windowGeneration?: number;
  transcriptRows: unknown;
  transcriptSessionKey: string;
  viewport: { current: HTMLDivElement | null };
}) {
  // A session route change resumes at the latest row. Measurement
  // snapshots survive re-entry, but a stale per-session scroll offset does not.
  const armedFollowSessionKey = useRef('');
  useLayoutEffect(() => {
    if (armedFollowSessionKey.current === transcriptSessionKey) return;
    armedFollowSessionKey.current = transcriptSessionKey;
    // Entry re-arms following ONLY. The virtual timeline owns the end
    // position; writing scrollTop here too made two authorities aim at
    // different offsets across the first frames (re-entry jump/flicker).
    armFollow();
  }, [armFollow, transcriptSessionKey]);
  const transcriptSwapRef = useRef({ sessionKey: '', generation: windowGeneration });
  useLayoutEffect(() => {
    const previous = transcriptSwapRef.current;
    // Session entry owns its own arm.
    if (previous.sessionKey !== transcriptSessionKey) {
      transcriptSwapRef.current = { sessionKey: transcriptSessionKey, generation: windowGeneration };
      return;
    }
    if (windowGeneration === undefined) return;
    transcriptSwapRef.current = { sessionKey: transcriptSessionKey, generation: windowGeneration };
    // Fewer rows alone can be a transient or partial snapshot; only a generation change names a history reset.
    if (previous.generation === undefined || previous.generation === windowGeneration) return;
    armFollow();
    scrollToEndRef.current();
  }, [armFollow, scrollToEndRef, transcriptSessionKey, windowGeneration]);
  const overflowCheck = useRef(0);
  const rearmIfFits = checkOverflow && !following && !hasNewer ? armFollow : null;
  const latest = useRef(rearmIfFits);
  latest.current = rearmIfFits;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a rows commit is the trigger; the body only measures the viewport.
  useLayoutEffect(() => {
    if (!rearmIfFits || overflowCheck.current) return;
    overflowCheck.current = window.requestAnimationFrame(() => {
      overflowCheck.current = 0;
      const element = viewport.current;
      if (!latest.current || !element) return;
      if (element.querySelector('.transcript-virtual-space[data-flow-layout="pending"]')) return;
      const clientHeight = element.clientHeight;
      if (clientHeight <= 0 || element.scrollHeight - clientHeight > 1) return;
      latest.current();
    });
  }, [rearmIfFits, transcriptRows, viewport]);
  useLayoutEffect(
    () => () => {
      if (overflowCheck.current) window.cancelAnimationFrame(overflowCheck.current);
      overflowCheck.current = 0;
    },
    []
  );
  return following || armedFollowSessionKey.current !== transcriptSessionKey;
}

import { useEffect } from 'react';

/** Re-place the open panels whenever the window or the visual viewport
 *  resizes or scrolls. */
export function useStudioViewportRelayout(mounted: boolean, layout: () => void): void {
  useEffect(() => {
    if (!mounted) return undefined;
    layout();
    const onViewport = () => layout();
    // A phone keyboard resizes and offsets the VISUAL viewport, which fires
    // no window resize on iOS: without these the panel kept its old box while
    // the composer moved and the two drifted apart.
    const visual = window.visualViewport;
    window.addEventListener('resize', onViewport);
    window.addEventListener('scroll', onViewport, true);
    visual?.addEventListener('resize', onViewport);
    visual?.addEventListener('scroll', onViewport);
    return () => {
      window.removeEventListener('resize', onViewport);
      window.removeEventListener('scroll', onViewport, true);
      visual?.removeEventListener('resize', onViewport);
      visual?.removeEventListener('scroll', onViewport);
    };
  }, [layout, mounted]);
}

/** Runs in the page (pass it to `page.evaluate`, or inline its source): resolves once no finite transition or
 *  animation is running, a frame after the last one ended so what its end event changed has landed. */
export async function pageAtRest() {
  for (;;) {
    await new Promise((resolve) => requestAnimationFrame(() => resolve()));
    const running = document
      .getAnimations()
      .filter((a) => a.playState === 'running' && Number.isFinite(a.effect?.getComputedTiming().endTime));
    if (!running.length) return;
    await Promise.all(running.map((a) => a.finished.catch(() => {})));
  }
}

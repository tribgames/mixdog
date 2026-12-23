/** What the name of a moving picture's frame starts with (VisualizeInline.tsx). The rest is random: no page can read it, so
 *  only the app's own frame has a name the app's document knows (host-pane-frame.ts). */
export const MOVING_PICTURE_FRAME = 'mixdog-moving-picture:';

/** Starts the picture's SMIL. Chromium lets an animation whose target is not laid out yet sleep until its first repeat, and
 *  a frame in a process of its own loads before it is laid out: the picture would stand still for one whole round. Laid
 *  out, and set to the time it is at, it goes on. A timer after the load is at times still too early; the first drawn
 *  frame is not. */
export const SMIL_START_SCRIPT = `(function () {
  function start() {
    requestAnimationFrame(function () {
      document.querySelectorAll('svg').forEach(function (svg) {
        if (svg.ownerSVGElement) return;
        svg.getBoundingClientRect();
        svg.setCurrentTime(svg.getCurrentTime());
      });
    });
  }
  if (document.readyState === 'complete') start();
  else window.addEventListener('load', start);
})();`;

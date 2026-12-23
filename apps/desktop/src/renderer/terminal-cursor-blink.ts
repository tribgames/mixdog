import type { Terminal } from '@xterm/xterm';

/** Half of the loop xterm declares: shown, then off. */
const BLINK_MS = 500;

/** The cursor xterm's DOM renderer (the phone, and a window without WebGL) gives a loop. */
const BLINKING_CURSOR = '.xterm-rows.xterm-focus .xterm-cursor-blink';

/** Steps the blinking cursor of xterm's DOM renderer from a timer; 26-editor.css holds xterm's own loop on the half
 *  `data-cursor-off` names. Left running, that loop changes a shadow, a border or colours, which Chromium animates on the
 *  main thread: a frame of the whole window at every screen refresh, for two different pictures a second. Returns the stop. */
export function blinkTerminalCursor(term: Terminal, host: HTMLElement): () => void {
  const page = host.ownerDocument;
  let timer: ReturnType<typeof setInterval> | undefined;
  let drawn: Element | null = null;
  const step = (cursor: Element | null) => {
    // xterm draws a new element where the cursor moves or its line changes; its loop starts over, shown, with each.
    if (cursor === drawn) return;
    drawn = cursor;
    clearInterval(timer);
    host.removeAttribute('data-cursor-off');
    if (cursor) timer = setInterval(() => host.toggleAttribute('data-cursor-off'), BLINK_MS);
  };
  const follow = () => step(page.visibilityState === 'hidden' ? null : host.querySelector(BLINKING_CURSOR));
  const renders = term.onRender(follow);
  // Focus redraws the cursor without a render event.
  host.addEventListener('focusin', follow);
  host.addEventListener('focusout', follow);
  page.addEventListener('visibilitychange', follow);
  return () => {
    renders.dispose();
    host.removeEventListener('focusin', follow);
    host.removeEventListener('focusout', follow);
    page.removeEventListener('visibilitychange', follow);
    step(null);
  };
}

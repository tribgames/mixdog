/** Travel before a finger pulls the sheet, or is left to what the sheet holds. */
const LOCK_PX = 5;
/** Release speed, in px/ms, that takes the sheet away however short the way was. */
const FLICK_PX_PER_MS = 0.5;
/** The part of its height after which a slow pull takes it away. */
const FAR = 0.25;

/** A finger pulls `sheet`, which stands at the foot of a phone's screen, down and away; let go early it springs back
 *  (dialog.css `[data-pulled]`). Any other way, and while what it holds is scrolled, the finger is the scroll's. Returns
 *  its end. */
export function pullAway(sheet: HTMLElement, close: () => void): () => void {
  let pull: { id: number; x: number; y: number; at: number; held: boolean } | null = null;
  /** The last press moved the sheet: a click it still ends in, as on iOS, presses nothing. */
  let pulled = false;
  const scrolled = (target: EventTarget | null) => {
    let part = target as Element | null;
    while (part && part !== sheet && !part.scrollTop) part = part.parentElement;
    return part !== null && part !== sheet;
  };
  const start = ({ isPrimary, pointerId, clientX, clientY, timeStamp, target }: PointerEvent) => {
    pulled = false;
    if (isPrimary && !scrolled(target)) pull = { id: pointerId, x: clientX, y: clientY, at: timeStamp, held: false };
  };
  const move = ({ pointerId, clientX, clientY }: PointerEvent) => {
    if (pointerId !== pull?.id) return;
    const down = clientY - pull.y;
    if (!pull.held) {
      const across = Math.abs(clientX - pull.x);
      if (Math.max(Math.abs(down), across) < LOCK_PX) return;
      if (across >= down) {
        pull = null;
        return;
      }
      pull.held = true;
      sheet.setPointerCapture(pointerId);
      sheet.dataset.pulled = '';
    }
    sheet.style.translate = `0 ${Math.max(0, down)}px`;
  };
  // The browser would take a held finger for a scroll.
  const keep = (event: TouchEvent) => {
    if (pull?.held) event.preventDefault();
  };
  const end = ({ type, pointerId, clientY, timeStamp }: PointerEvent) => {
    if (pointerId !== pull?.id) return;
    const { held, y, at } = pull;
    pull = null;
    if (!held) return;
    pulled = true;
    delete sheet.dataset.pulled;
    const down = clientY - y;
    const away = down > sheet.offsetHeight * FAR || down / Math.max(1, timeStamp - at) > FLICK_PX_PER_MS;
    if (type === 'pointerup' && away) close();
    else sheet.style.translate = '';
  };
  const click = (event: MouseEvent) => {
    // A key's click counts no presses.
    if (!pulled || !event.detail) return;
    event.preventDefault();
    event.stopPropagation();
  };
  sheet.addEventListener('pointerdown', start);
  sheet.addEventListener('pointermove', move);
  sheet.addEventListener('touchmove', keep, { passive: false });
  sheet.addEventListener('pointerup', end);
  sheet.addEventListener('pointercancel', end);
  sheet.addEventListener('click', click, true);
  return () => {
    sheet.removeEventListener('pointerdown', start);
    sheet.removeEventListener('pointermove', move);
    sheet.removeEventListener('touchmove', keep);
    sheet.removeEventListener('pointerup', end);
    sheet.removeEventListener('pointercancel', end);
    sheet.removeEventListener('click', click, true);
  };
}

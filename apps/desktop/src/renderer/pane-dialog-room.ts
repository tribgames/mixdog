/** Insets the pane's scrim to the room its surface keeps (`--pane-dialog-*`, 30-dialogs.css): the surface stack
 *  less what the conversation gives up beside the session panel (`--session-rail-reserve`, session-rail.css), so the
 *  card centres where the conversation does, clear of the tab strip, the side dock and the panel. */
export function centreOnPaneSurface(pane: HTMLElement, layer: HTMLElement): (() => void) | undefined {
  const surface = pane.querySelector<HTMLElement>(':scope > .pane-surface-stack');
  if (!surface) return undefined;
  const place = () => {
    const cell = pane.getBoundingClientRect();
    const room = surface.getBoundingClientRect();
    const reserve = Number.parseFloat(getComputedStyle(pane).getPropertyValue('--session-rail-reserve')) || 0;
    layer.style.setProperty('--pane-dialog-top', `${room.top - cell.top}px`);
    layer.style.setProperty('--pane-dialog-right', `${cell.right - room.right + reserve}px`);
    layer.style.setProperty('--pane-dialog-bottom', `${cell.bottom - room.bottom}px`);
    layer.style.setProperty('--pane-dialog-left', `${room.left - cell.left}px`);
  };
  place();
  const resized = new ResizeObserver(place);
  resized.observe(pane);
  resized.observe(surface);
  const reserved = new MutationObserver(place);
  reserved.observe(pane, { attributes: true, attributeFilter: ['style'] });
  return () => {
    resized.disconnect();
    reserved.disconnect();
  };
}

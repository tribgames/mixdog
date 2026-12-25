/** Where a pressed link or file opens on this device; '' until the user has answered the first press's question. */
export type LinkOpenPlace = 'inside' | 'default-app';

export const LINK_OPEN_PLACE_KEY = 'mixdog.desktop.link-open-place.v1';
export const LINK_OPEN_PLACE_CHANGED = 'mixdog:link-open-place-changed';
/** The answer storage refused to keep: it holds for this window. */
let unsaved: LinkOpenPlace | '' = '';

export function getLinkOpenPlace(): LinkOpenPlace | '' {
  if (unsaved) return unsaved;
  try {
    const stored = window.localStorage.getItem(LINK_OPEN_PLACE_KEY);
    return stored === 'inside' || stored === 'default-app' ? stored : '';
  } catch {
    return '';
  }
}

export function setLinkOpenPlace(place: LinkOpenPlace): boolean {
  try {
    window.localStorage.setItem(LINK_OPEN_PLACE_KEY, place);
    unsaved = '';
  } catch {
    unsaved = place;
  }
  window.dispatchEvent(new window.Event(LINK_OPEN_PLACE_CHANGED));
  return !unsaved;
}

export function subscribeLinkOpenPlace(listener: () => void): () => void {
  window.addEventListener(LINK_OPEN_PLACE_CHANGED, listener);
  return () => window.removeEventListener(LINK_OPEN_PLACE_CHANGED, listener);
}

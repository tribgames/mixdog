// Streamed preview URLs embed the media session: when it changes (reconnect)
// the old URLs are dead, so mounted previews must resolve theirs again.
let mediaSessionEpoch = 0;
const mediaSessionListeners = new Set<() => void>();

/** Called when the authenticated media session is published or revoked. */
export function notifyMediaSessionChanged(): void {
  mediaSessionEpoch += 1;
  for (const listener of [...mediaSessionListeners]) listener();
}

export function subscribeMediaSession(listener: () => void): () => void {
  mediaSessionListeners.add(listener);
  return () => {
    mediaSessionListeners.delete(listener);
  };
}

export const getMediaSessionEpoch = (): number => mediaSessionEpoch;

export function hasMediaSessionListeners(): boolean {
  return mediaSessionListeners.size > 0;
}

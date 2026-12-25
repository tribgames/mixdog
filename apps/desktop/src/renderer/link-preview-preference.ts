export const LINK_PREVIEW_KEY = 'mixdog.desktop.link-preview.v1';
export const LINK_PREVIEW_CHANGED = 'mixdog:link-preview-changed';
let fallbackEnabled = true;

export function getLinkPreview(): boolean {
  try {
    const stored = window.localStorage.getItem(LINK_PREVIEW_KEY);
    if (stored === 'on' || stored === 'off') fallbackEnabled = stored === 'on';
  } catch {
    // Desktop-local preferences degrade to the in-memory value.
  }
  return fallbackEnabled;
}

export function setLinkPreview(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(LINK_PREVIEW_KEY, enabled ? 'on' : 'off');
    persisted = true;
  } catch {
    // The current renderer still applies the in-memory preference.
  }
  try {
    window.dispatchEvent(new window.Event(LINK_PREVIEW_CHANGED));
  } catch {
    // Non-browser imports keep the in-memory preference only.
  }
  return persisted;
}

export function subscribeLinkPreview(listener: () => void): () => void {
  const onChange = () => listener();
  window.addEventListener(LINK_PREVIEW_CHANGED, onChange);
  return () => window.removeEventListener(LINK_PREVIEW_CHANGED, onChange);
}

/** Main-tab open mode of a chat link where no side dock hosts files. */
export function chatLinkMainTabMode(linkPreview: boolean): 'preview' | 'pinned' {
  return linkPreview ? 'preview' : 'pinned';
}

export const NEXT_MESSAGE_SUGGESTION_KEY = 'mixdog.desktop.next-message-suggestion.v1';
export const NEXT_MESSAGE_SUGGESTION_CHANGED = 'mixdog:next-message-suggestion-changed';
let fallbackEnabled = false;

export function getNextMessageSuggestion(): boolean {
  try {
    const stored = window.localStorage.getItem(NEXT_MESSAGE_SUGGESTION_KEY);
    if (stored === 'on' || stored === 'off') fallbackEnabled = stored === 'on';
  } catch {
    // Desktop-local preferences degrade to the in-memory value.
  }
  return fallbackEnabled;
}

export function setNextMessageSuggestion(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(NEXT_MESSAGE_SUGGESTION_KEY, enabled ? 'on' : 'off');
    persisted = true;
  } catch {
    // The current renderer still applies the in-memory preference.
  }
  try {
    window.dispatchEvent(new window.Event(NEXT_MESSAGE_SUGGESTION_CHANGED));
  } catch {
    // Non-browser imports keep the in-memory preference only.
  }
  return persisted;
}

export function subscribeNextMessageSuggestion(listener: () => void): () => void {
  const onChange = () => listener();
  window.addEventListener(NEXT_MESSAGE_SUGGESTION_CHANGED, onChange);
  return () => window.removeEventListener(NEXT_MESSAGE_SUGGESTION_CHANGED, onChange);
}

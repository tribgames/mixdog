export const QUESTION_CONFIRM_KEY = 'mixdog.desktop.question-confirm.v1';
export const QUESTION_CONFIRM_CHANGED = 'mixdog:question-confirm-changed';
let fallbackEnabled = false;

export function getQuestionConfirm(): boolean {
  try {
    const stored = window.localStorage.getItem(QUESTION_CONFIRM_KEY);
    if (stored === 'on' || stored === 'off') fallbackEnabled = stored === 'on';
  } catch {
    // Desktop-local preferences degrade to the in-memory value.
  }
  return fallbackEnabled;
}

export function setQuestionConfirm(enabled: boolean): boolean {
  fallbackEnabled = enabled;
  let persisted = false;
  try {
    window.localStorage.setItem(QUESTION_CONFIRM_KEY, enabled ? 'on' : 'off');
    persisted = true;
  } catch {
    // The current renderer still applies the in-memory preference.
  }
  try {
    window.dispatchEvent(new window.Event(QUESTION_CONFIRM_CHANGED));
  } catch {
    // Non-browser imports keep the in-memory preference only.
  }
  return persisted;
}

export function subscribeQuestionConfirm(listener: () => void): () => void {
  const onChange = () => listener();
  window.addEventListener(QUESTION_CONFIRM_CHANGED, onChange);
  return () => window.removeEventListener(QUESTION_CONFIRM_CHANGED, onChange);
}

export type ConversationWidth = 'default' | 'wide' | 'full';

export const CONVERSATION_WIDTH_KEY = 'mixdog.desktop.conversation-width.v1';
export const CONVERSATION_WIDTH_CHANGED = 'mixdog:conversation-width-changed';
const WIDTH_PROPERTY = '--mx-conversation-width';

/** The widest the text of a conversation runs; '' is the stylesheet's own (desktop/12-transcript.css), 100% its pane's. */
const TEXT_WIDTHS: Readonly<Record<ConversationWidth, string>> = { default: '', wide: '1120px', full: '100%' };

/** The choice storage refused to keep: it holds for this window. */
let unsaved: ConversationWidth | null = null;

function isConversationWidth(value: unknown): value is ConversationWidth {
  return typeof value === 'string' && Object.hasOwn(TEXT_WIDTHS, value);
}

export function getConversationWidth(): ConversationWidth {
  if (unsaved) return unsaved;
  try {
    const stored = window.localStorage.getItem(CONVERSATION_WIDTH_KEY);
    return isConversationWidth(stored) ? stored : 'default';
  } catch {
    return 'default';
  }
}

export function setConversationWidth(width: ConversationWidth): void {
  try {
    window.localStorage.setItem(CONVERSATION_WIDTH_KEY, width);
    unsaved = null;
  } catch {
    unsaved = width;
  }
  window.dispatchEvent(new window.Event(CONVERSATION_WIDTH_CHANGED));
}

export function subscribeConversationWidth(listener: () => void): () => void {
  window.addEventListener(CONVERSATION_WIDTH_CHANGED, listener);
  return () => window.removeEventListener(CONVERSATION_WIDTH_CHANGED, listener);
}

function applyConversationWidth(): void {
  const { style } = document.documentElement;
  const width = TEXT_WIDTHS[getConversationWidth()];
  if (width) style.setProperty(WIDTH_PROPERTY, width);
  else style.removeProperty(WIDTH_PROPERTY);
}

/** Applies the stored width before the first paint and on every change. */
export function installConversationWidth(): () => void {
  applyConversationWidth();
  return subscribeConversationWidth(applyConversationWidth);
}

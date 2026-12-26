// The reply style a test's conversation is drawn in: all of a turn's rows, unless the test asks for another.
export const REPLY_STYLE_KEY = 'mixdog.desktop.reply-style-heard.v1';

/** Has the pages `page` opens hear `style` first; one with no storage of its own gets one that holds that alone. */
export async function pageHearsReplyStyle(page, style = 'full') {
  const hear = (key, heard) => {
    try {
      if (window.localStorage.getItem(key) === null) window.localStorage.setItem(key, heard);
    } catch {
      const kept = new Map([[key, heard]]);
      const value = {
        getItem: (name) => kept.get(name) ?? null,
        setItem: (name, text) => void kept.set(name, String(text)),
        removeItem: (name) => void kept.delete(name),
      };
      Object.defineProperty(window, 'localStorage', { configurable: true, value });
    }
  };
  await page.evaluateOnNewDocument(hear, REPLY_STYLE_KEY, style);
  await page.evaluate(hear, REPLY_STYLE_KEY, style);
}

/** Address-bar entry → URL: explicit schemes pass through, host-shaped text
 * gets https://, localhost and IP addresses get http:// (as in Chrome: they
 * rarely hold a certificate), anything else becomes a web search. */
export function normalizeAddressInput(input: string): string {
  const text = input.trim();
  if (!text) return '';
  if (/^https?:/i.test(text)) return text;
  if (/^(localhost|\d{1,3}(\.\d{1,3}){3})(:\d+)?([/?#]\S*)?$/i.test(text)) return `http://${text}`;
  if (/^[\w.-]+\.[a-z]{2,}(:\d+)?([/?#]\S*)?$/i.test(text)) return `https://${text}`;
  return `https://www.google.com/search?q=${encodeURIComponent(text)}`;
}

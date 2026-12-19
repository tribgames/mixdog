import { gzipSync } from 'node:zlib';

// Each page needs its own script and styles, but DevTools need not carry the full escaped sources every time.
export function pageAssets(script, styles) {
  const packed = [script, styles].map((text) => gzipSync(text, { level: 1 }).toString('base64'));
  return (page, extraStyle = '') =>
    page.evaluate(
      async (sources, extra) => {
        const [code, css] = await Promise.all(
          sources.map((source) => {
            const bytes = Uint8Array.fromBase64
              ? Uint8Array.fromBase64(source)
              : Uint8Array.from(atob(source), (char) => char.charCodeAt(0));
            const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip'));
            return new Response(stream).text();
          })
        );
        for (const text of extra ? [css, extra] : [css]) {
          const sheet = document.createElement('style');
          sheet.textContent = text;
          document.head.append(sheet);
        }
        const entry = document.createElement('script');
        entry.text = code;
        document.head.append(entry);
      },
      packed,
      extraStyle
    );
}

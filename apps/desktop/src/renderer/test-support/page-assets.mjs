import { createHash } from 'node:crypto';
import { gzipSync } from 'node:zlib';

// Each page needs its own script and styles, but DevTools need not carry the full escaped sources every time, nor carry
// them at all to a page whose opener (warm-pages.mjs) has them.
export function pageAssets(script, styles) {
  const packed = [script, styles].map((text) => gzipSync(text, { level: 1 }).toString('base64'));
  const key = createHash('sha256').update(script).update(styles).digest('hex');
  return async (page, extraStyle = '') => {
    const kept = await page.evaluate((id) => Boolean(window.opener?.keptAssets?.[id]), key);
    await page.evaluate(
      async (id, sources, extra) => {
        const { opener } = window;
        const [code, css] =
          opener?.keptAssets?.[id] ??
          (await Promise.all(
            sources.map((source) => {
              const bytes = Uint8Array.fromBase64
                ? Uint8Array.fromBase64(source)
                : Uint8Array.from(atob(source), (char) => char.charCodeAt(0));
              const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip'));
              return new Response(stream).text();
            })
          ));
        if (opener) opener.keptAssets = { ...opener.keptAssets, [id]: [code, css] };
        for (const text of extra ? [css, extra] : [css]) {
          const sheet = document.createElement('style');
          sheet.textContent = text;
          document.head.append(sheet);
        }
        const entry = document.createElement('script');
        entry.text = code;
        document.head.append(entry);
      },
      key,
      kept ? [] : packed,
      extraStyle
    );
  };
}

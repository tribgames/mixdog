import assert from 'node:assert/strict';
import test from 'node:test';

import createDOMPurify from 'dompurify';
import { JSDOM } from 'jsdom';

import {
  buildInlineDocument,
  INLINE_FRAME_CSP,
  INLINE_FRAME_SANDBOX,
  MOVING_FRAME_SANDBOX,
  renderInlineContent,
  useInlinePurifier,
} from './visualize-inline.ts';

// biome-ignore lint/correctness/useHookAtTopLevel: useInlinePurifier is a module's test seam setter, not a React hook
useInlinePurifier(createDOMPurify(new JSDOM('').window));

const dark = {
  scheme: 'dark',
  background: '#111111',
  text: '#eeeeee',
  muted: '#999999',
  border: '#333333',
  accent: '#58a6ff',
};

test('the frame is fully sandboxed under a no-network, no-script CSP', () => {
  // No allow-scripts (nothing runs); the app's origin only so the app can hear a pinch on it.
  assert.equal(INLINE_FRAME_SANDBOX, 'allow-same-origin');
  // Never both: a frame that may run the app's relay has no origin to reach the app from.
  assert.equal(MOVING_FRAME_SANDBOX, 'allow-scripts');
  assert.equal(INLINE_FRAME_CSP, "default-src 'none'; style-src 'unsafe-inline'; img-src data:");
  const doc = buildInlineDocument('<p>hi</p>', dark);
  assert.ok(doc.includes(`<meta http-equiv="Content-Security-Policy" content="${INLINE_FRAME_CSP}">`));
  assert.ok(doc.includes('<body style') === false);
  assert.ok(doc.includes('<p>hi</p>'));
});

test('bad chart JSON is a render error, not a throw', async () => {
  const bad = await renderInlineContent({ kind: 'chart', source: '{"series": [' }, dark);
  assert.equal(bad.ok, false);
  assert.match(bad.error, /^Invalid chart JSON/);
  const notObject = await renderInlineContent({ kind: 'chart', source: '[1,2]' }, dark);
  assert.equal(notObject.ok, false);
  assert.match(notObject.error, /JSON object/);
});

test('SVG is sanitized: scripts, handlers and external links are removed', async () => {
  const source =
    '<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(2)</script>' +
    '<a href="https://evil.example/"><circle cx="5" cy="5" r="4" onclick="alert(3)"/></a>' +
    '<a href="#sec"><rect width="2" height="2"/></a></svg>';
  const result = await renderInlineContent({ kind: 'svg', source }, dark);
  assert.equal(result.ok, true);
  assert.equal(/script|onload|onclick|alert|evil\.example/i.test(result.html), false, result.html);
  assert.match(result.html, /<circle/);
  assert.match(result.html, /href="#sec"/);
  const notSvg = await renderInlineContent({ kind: 'svg', source: '<div>x</div>' }, dark);
  assert.equal(notSvg.ok, false);
});

test('HTML and Markdown render without scripts or off-page links', async () => {
  const html = await renderInlineContent(
    {
      kind: 'html',
      source:
        '<style>p{color:red}</style><p onclick="x()">a</p><script>x()</script><a href="https://evil.example/">l</a>',
    },
    dark
  );
  assert.equal(html.ok, true);
  assert.match(html.html, /<style>/);
  assert.equal(/script|onclick|evil\.example/i.test(html.html), false, html.html);

  const markdown = await renderInlineContent(
    { kind: 'markdown', source: '# Title\n\n- one\n- two\n\n<script>x()</script>\n\n[link](https://evil.example/)' },
    dark
  );
  assert.equal(markdown.ok, true);
  assert.match(markdown.html, /<h1>Title<\/h1>/);
  assert.match(markdown.html, /<li>one<\/li>/);
  assert.equal(/script|evil\.example/i.test(markdown.html), false, markdown.html);
});

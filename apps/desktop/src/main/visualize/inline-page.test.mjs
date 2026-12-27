import assert from 'node:assert/strict';
import test from 'node:test';

import { inlinePageFiles } from './inline-page.ts';

test('a chart page carries its option as data and the bundled library by file', async () => {
  const files = await inlinePageFiles(
    { kind: 'chart', source: '{"title":{"text":"</script><b>"}}' },
    async () => 'window.echarts={};'
  );
  assert.deepEqual(Object.keys(files).sort(), ['echarts.js', 'index.html']);
  const page = files['index.html'].body.toString();
  assert.match(page, /<script src="echarts\.js"><\/script>/);
  // The option can neither close its block nor inject markup.
  assert.equal(page.includes('</script><b>'), false);
  assert.match(
    page,
    /<script type="application\/json" id="option">\{"title":\{"text":"\\u003c\/script>\\u003cb>"\}\}<\/script>/
  );
  assert.equal(files['echarts.js'].body.toString(), 'window.echarts={};');
  assert.doesNotMatch(page, /https?:\/\//, 'no CDN or any other address');
  // Bad JSON is reported by the page itself.
  assert.match(page, /Invalid chart JSON/);

  const html = await inlinePageFiles({ kind: 'html', source: '<h1>x</h1><script>1</script>' });
  assert.deepEqual(Object.keys(html), ['index.html']);
  const body = html['index.html'].body.toString();
  assert.ok(body.endsWith('<h1>x</h1><script>1</script>'), 'the author markup follows the prelude unchanged');
  assert.ok(body.startsWith('<style data-mixdog-theme>'));
});

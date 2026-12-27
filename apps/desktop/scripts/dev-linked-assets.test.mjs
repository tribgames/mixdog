import assert from 'node:assert/strict';
import { test } from 'node:test';
import { otherDriveFile } from './dev-linked-assets.ts';

// What the renderer asks for at start when node_modules really is on C: and the dev server runs on D: (the two Hangul
// slices and the mono face bootstrap.tsx loads before the first layout).
const MODULES = '/@fs/C:/install/node_modules';
const HANGUL = `${MODULES}/pretendard/dist/web/variable/woff2-dynamic-subset/PretendardVariable.subset.90.woff2`;
const MONO = `${MODULES}/@fontsource-variable/jetbrains-mono/files/jetbrains-mono-latin-wght-normal.woff2`;

test('only an asset request for another drive is taken over', () => {
  assert.equal(otherDriveFile(HANGUL, 'D'), HANGUL.slice('/@fs/'.length));
  assert.equal(otherDriveFile(MONO, 'D'), MONO.slice('/@fs/'.length));
  // The codicon font carries a hash query; an encoded path is decoded.
  assert.equal(
    otherDriveFile(`${MODULES}/@vscode/codicons/dist/codicon.ttf?9aab63`, 'D'),
    'C:/install/node_modules/@vscode/codicons/dist/codicon.ttf'
  );
  assert.equal(otherDriveFile('/@fs/C:/my%20install/a.woff2', 'D'), 'C:/my install/a.woff2');
  // The same drive, in either case, is the dev server's own: it finds that file itself.
  assert.equal(otherDriveFile(HANGUL, 'C'), null);
  assert.equal(otherDriveFile(HANGUL.replace('C:', 'c:'), 'C'), null);
  // A module request of an asset is the transform middleware's.
  for (const query of ['?import', '?url', '?raw', '?inline', '?t=1&import', '?worker']) {
    assert.equal(otherDriveFile(`${MONO}${query}`, 'D'), null, query);
  }
  // Not an /@fs/ request, no drive, or a path that climbs.
  assert.equal(otherDriveFile('/seti.woff', 'D'), null);
  assert.equal(otherDriveFile('/@fs/install/a.woff2', 'D'), null);
  assert.equal(otherDriveFile('/@fs/C:/install/../secret/a.woff2', 'D'), null);
  assert.equal(otherDriveFile('/@fs/C:/install/%E0%A4%A/a.woff2', 'D'), null);
});

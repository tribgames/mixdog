import assert from 'node:assert/strict';
import test from 'node:test';
import { readRowsForDisplay } from '../../src/rows/read-row-numbers.mjs';

test('display numbers tab-prefixed rows the same as marker runs, keeping every other line', () => {
  const tabbed = [
    'read 2',
    '',
    'a.js [ok]',
    '5\t  line 5',
    '6\t\tx',
    '7\t12→not a row',
    '[lines 5-7 of 90; offset:8 for more]',
    '',
    'b.go [ok]',
    '1\t',
  ].join('\n');
  const marked = [
    'read 2',
    '',
    'a.js [ok]',
    '[lines 5-7]',
    '  line 5',
    '\tx',
    '12→not a row',
    '[lines 5-7 of 90; offset:8 for more]',
    '',
    'b.go [ok]',
    '[lines 1-1]',
    '',
  ].join('\n');
  const shown = [
    'read 2',
    '',
    'a.js [ok]',
    '5→  line 5',
    '6→\tx',
    '7→12→not a row',
    '[lines 5-7 of 90; offset:8 for more]',
    '',
    'b.go [ok]',
    '1→',
  ].join('\n');
  assert.equal(readRowsForDisplay(tabbed), shown);
  assert.equal(readRowsForDisplay(marked), shown);
});

test('read cards and summaries show the same rows and count for tab-prefixed and marker rows', async () => {
  const { deriveToolCardModel } = await import('../../src/rows/tool-card-model.mjs');
  const card = (result) => deriveToolCardModel({ name: 'read', args: { file_path: 'a.js' }, result });
  const tabbed = card('1\t  line 1\n2\t  line 2\n3\t  line 3\n[lines 1-3 of 3]');
  const marked = card('[lines 1-3]\n  line 1\n  line 2\n  line 3\n[lines 1-3 of 3]');
  for (const shown of [tabbed, marked]) {
    assert.equal(shown.displayedResultBodyText, '1→  line 1\n2→  line 2\n3→  line 3\n[lines 1-3 of 3]');
    assert.equal(shown.resultSummary, '4 lines');
  }
});

test('the line naming a read view is not shown as file text', () => {
  assert.equal(readRowsForDisplay('[src/a.rs#0A1B2C3D]\n3\tx\n4\ty'), '3→x\n4→y');
  assert.equal(readRowsForDisplay('a.js [ok]\n[a.js#FF00FF00]\n1\tx'), 'a.js [ok]\n1→x');
  assert.equal(readRowsForDisplay('[app/[id]/page.tsx#0A1B2C3D]\n3\tx'), '3→x');
  const mixed = 'read 2\n\na.js [ok]\n[a.js#FF00FF00]\n1\tx\n\n[app/[id]/page.tsx#0A1B2C3D]\n3\ty';
  assert.equal(readRowsForDisplay(mixed), 'read 2\n\na.js [ok]\n1→x\n\napp/[id]/page.tsx [ok]\n3→y');
});

test('a marker that does not fit the rows below it is left as text', () => {
  assert.equal(readRowsForDisplay('[lines 1-5]\nonly one row'), '[lines 1-5]\nonly one row');
});

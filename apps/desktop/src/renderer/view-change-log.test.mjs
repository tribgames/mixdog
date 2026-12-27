// A change of the focused pane's shown tab with no gesture in the page behind it leaves one bounded line in the desktop
// log, written where the change is made; the page's user activation plays no part.
import test from 'node:test';
import assert from 'node:assert/strict';
import { logViewChange, viewLabel } from './view-change-log.ts';
import { normalizeRendererViewChangeDiagnostic } from '../main/renderer-recovery.ts';

test('two file tabs are told apart by a digest, and no path or title text reaches the line', (t) => {
  const notes = viewLabel({ kind: 'file', project: '/secret/project', rel: 'notes.md' });
  const plan = viewLabel({ kind: 'file', project: '/secret/project', rel: 'plan.md' });
  assert.notEqual(notes, plan);
  for (const label of [notes, plan]) assert.match(label, /^file:[0-9a-f]{8}$/);
  const lines = [];
  globalThis.window = { mixdogDesktop: { rendererDiagnostic: (line) => lines.push(line) } };
  t.after(() => delete globalThis.window);
  logViewChange('link-open', plan, notes);
  assert.deepEqual(
    lines,
    [{ kind: 'view-change', from: notes, to: plan, cause: 'link-open' }],
    'a file-to-file change'
  );
  assert.deepEqual(normalizeRendererViewChangeDiagnostic(lines[0]), { from: notes, to: plan, cause: 'link-open' });
  // The main side keeps a label only in those shapes: a path, a title or an overlong id is no label.
  assert.deepEqual(
    normalizeRendererViewChangeDiagnostic({
      kind: 'view-change',
      from: `session:${'x'.repeat(400)}`,
      to: 'C:\\Users\\me\\file name.txt',
      cause: 'made-up',
    }),
    { from: '', to: '', cause: 'unknown' }
  );
  assert.deepEqual(
    normalizeRendererViewChangeDiagnostic({
      kind: 'view-change',
      from: 'file:notes.md',
      to: 'Quarterly plan',
      cause: 'link-open',
    }),
    { from: '', to: '', cause: 'link-open' }
  );
  assert.equal(normalizeRendererViewChangeDiagnostic({ kind: 'follow-release' }), null);
});

test('main keeps only real tab kinds and session ids the core accepts, up to their full length', () => {
  const kept = (label) =>
    normalizeRendererViewChangeDiagnostic({ kind: 'view-change', from: label, to: 'new', cause: 'link-open' }).from;
  const tabs = [
    { kind: 'new', draftId: 'd1' },
    { kind: 'project', path: 'C:\\secret' },
    { kind: 'file', project: '/p', rel: 'a.md' },
    { kind: 'studio', id: 's' },
    { kind: 'terminal', id: 't' },
    { kind: 'browser', id: 'b', url: 'https://x.test' },
    { kind: 'pull-request', project: '/p', number: 1, mode: 'overview' },
    { kind: 'diff', project: '/p', rel: 'a.md', source: 'staged' },
  ];
  for (const selection of tabs) assert.equal(kept(viewLabel(selection)), viewLabel(selection), selection.kind);
  const longest = `session:${'a'.repeat(256)}`;
  assert.equal(kept(longest), longest, 'a 256-character id');
  assert.equal(kept(`session:${'a'.repeat(200)}`), `session:${'a'.repeat(200)}`);
  for (const refused of [
    `session:${'a'.repeat(257)}`,
    'session:notes.md',
    'session:',
    'payroll:deadbeef',
    'session:a b',
  ]) {
    assert.equal(kept(refused), '', refused);
  }
});

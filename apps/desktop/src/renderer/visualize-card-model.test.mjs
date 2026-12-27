import assert from 'node:assert/strict';
import test from 'node:test';

import { sameTarget, visualizeCardTab, visualizeTabForTargets } from './visualize-card-model.ts';

test('outside-root exact targets never match a relative lead tab of the same suffix', () => {
  const worktreeTarget = 'D:/worktrees/feat/docs/preview.html';
  assert.equal(sameTarget('docs/preview.html', worktreeTarget, false), true, 'default keeps remote relative matching');
  assert.equal(sameTarget('docs/preview.html', worktreeTarget, true), false, 'exact rejects relative suffix match');
  assert.equal(sameTarget('C:/Project/app/docs/preview.html', worktreeTarget, true), false);
  assert.equal(
    sameTarget('d:\\worktrees\\feat\\docs\\preview.html', worktreeTarget, true),
    true,
    'exact matches the same Windows path regardless of drive case or separators'
  );
  assert.equal(
    sameTarget('.//tmp/report.html', '/tmp/report.html', true),
    false,
    'a relative spelling is never an absolute file'
  );
  assert.equal(
    sameTarget('preview.html', worktreeTarget, true),
    false,
    'the host matches an outside file by its full path only'
  );
  globalThis.window = { mixdogRemoteServer: 'pc' };
  try {
    assert.equal(
      sameTarget('preview.html', worktreeTarget, true),
      true,
      'a remote client sees an outside file by its bare name'
    );
    assert.equal(sameTarget('docs/preview.html', worktreeTarget, true), false, 'never by a folder path of the session');
  } finally {
    delete globalThis.window;
  }

  const leadRelTab = { id: 'v1', label: 'preview.html', revision: 1, panes: [{ target: 'docs/preview.html' }] };
  const leadAbsTab = {
    id: 'v2',
    label: 'preview.html',
    revision: 1,
    panes: [{ target: 'C:/Project/app/docs/preview.html' }],
  };
  const worktreeTab = { id: 'v3', label: 'preview.html', revision: 1, panes: [{ target: worktreeTarget }] };

  const leadOnly = { sessionId: 's1', tabs: [leadRelTab, leadAbsTab], active: 'v1' };
  assert.equal(visualizeTabForTargets(leadOnly, [worktreeTarget], true), null);
  assert.equal(
    visualizeCardTab(leadOnly, {
      id: 'preview:cp:outside',
      pending: false,
      targets: [worktreeTarget],
      exactTargets: true,
      label: 'preview.html',
      tabId: 'v3',
      at: 1,
      preview: true,
    }),
    null,
    'a closed exact-target card never rebinds to a lead tab with the same relative path'
  );

  const withWorktree = { sessionId: 's1', tabs: [leadRelTab, worktreeTab], active: 'v1' };
  assert.equal(visualizeTabForTargets(withWorktree, [worktreeTarget], true)?.id, 'v3');
});

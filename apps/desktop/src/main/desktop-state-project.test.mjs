import test from 'node:test';
import assert from 'node:assert/strict';
import { desktopSessionSummaries } from './desktop-state';

test('an agent home holding only routine results stays in the catalog with its last line', () => {
  const base = {
    cwd: 'C:\\workspace\\unclassified',
    desktopSession: { classification: 'task', projectPath: null },
    title: '',
    preview: '',
    realTurnCount: 0,
    lastUsedAt: 7,
    lastMessagePreview: '⏱ Schedule · nightly — ok',
  };
  const summaries = desktopSessionSummaries([
    { ...base, id: 'sess_home_lead', messageCount: 1 },
    { ...base, id: 'sess_home_empty', messageCount: 0 },
    { ...base, id: 'sess_scratch', messageCount: 1 },
  ]);
  assert.deepEqual(
    summaries.map((row) => row.id),
    ['sess_home_lead']
  );
  assert.equal(summaries[0].agentHome, 'lead');
  assert.equal(summaries[0].messageCount, 1);
  assert.equal(summaries[0].activityAt, 7);
  assert.equal(summaries[0].lastMessagePreview, '⏱ Schedule · nightly — ok');
});

test('a worktree-bound session stays grouped under its registered project', () => {
  const summaries = desktopSessionSummaries([
    {
      id: 'worktree',
      title: 'Conversation worktree',
      cwd: 'C:\\data\\worktrees-v1\\0123456789abcdef\\fix-login',
      desktopSession: { classification: 'project', projectPath: 'C:\\Project\\mixdog' },
      workspace: {
        projectPath: 'C:\\Project\\mixdog',
        cwd: 'C:\\data\\worktrees-v1\\0123456789abcdef\\fix-login',
        branch: 'mixdog/fix-login',
        worktreeId: 'fix-login',
      },
    },
  ]);
  assert.equal(summaries[0].projectPath, 'C:\\Project\\mixdog');
  assert.equal(summaries[0].cwd, 'C:\\data\\worktrees-v1\\0123456789abcdef\\fix-login');
  assert.equal(summaries[0].classification, 'project');
});

test('a compacted project session with no surviving title source stays in the catalog; abandoned and internal rows stay hidden', () => {
  const desktopSession = { classification: 'project', projectPath: 'C:\\Project\\mixdog' };
  const base = { cwd: 'C:\\Project\\mixdog', desktopSession, title: '', preview: '' };
  const summaries = desktopSessionSummaries([
    { ...base, id: 'compacted', messageCount: 3 },
    { ...base, id: 'empty', messageCount: 0 },
    { ...base, id: 'internal', messageCount: 1, preview: '[mixdog-runtime] resume' },
  ]);
  assert.deepEqual(
    summaries.map((row) => row.id),
    ['compacted']
  );
  assert.equal(summaries[0].title, 'Untitled session');
  assert.equal(summaries[0].projectPath, 'C:\\Project\\mixdog');
  assert.equal(summaries[0].classification, 'project');
});

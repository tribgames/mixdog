// A core connection's sidebar rows are classified like the desktop's own session rows: a stored classification is kept, a row the core sends with
// none (`classification: {}`) falls back to its folder (`desktopSessionSummaries`).
import assert from 'node:assert/strict';
import test from 'node:test';

import { desktopSessionSummaries } from '../desktop-state.ts';
import { createThreadRowSummaries, summariesOfThreadRows } from './thread-rows.ts';

const row = (id, extra) => ({
  id,
  title: 'Titled',
  preview: 'hello',
  messageCount: 2,
  updatedAt: 10,
  classification: {},
  projectPath: null,
  ...extra,
});

test('a stored classification of a core row is kept', () => {
  const [task, project] = summariesOfThreadRows([
    row('t_task', { cwd: 'C:\\Repo', classification: 'task' }),
    row('t_project', { cwd: 'C:\\Repo', classification: 'project', projectPath: 'C:\\Repo' }),
  ]);
  assert.equal(task.classification, 'task');
  assert.equal(task.projectPath, null);
  assert.equal(project.classification, 'project');
  assert.equal(project.projectPath, 'C:\\Repo');
});

test("an agent's worker session keeps the mark the sidebar hides it by, as a stored row gives it", () => {
  const [lead, worker] = summariesOfThreadRows([
    row('t_lead', { cwd: 'C:\\Repo', classification: 'project', projectPath: 'C:\\Repo' }),
    row('t_worker', { cwd: 'C:\\Repo', classification: 'project', projectPath: 'C:\\Repo', agentSession: true }),
  ]);
  // The same two as a stored listing holds them: the worker is `agent-only`.
  const node = desktopSessionSummaries([
    {
      ...row('t_lead', { cwd: 'C:\\Repo' }),
      classification: undefined,
      owner: 'cli',
      agent: 'lead',
      visibility: 'ordinary',
    },
    {
      ...row('t_worker', { cwd: 'C:\\Repo' }),
      classification: undefined,
      owner: 'agent',
      agent: 'worker',
      visibility: 'agent-only',
    },
  ]);
  assert.deepEqual([lead.agentSession, worker.agentSession], [undefined, true]);
  assert.deepEqual(
    [lead.agentSession, worker.agentSession],
    node.map((summary) => summary.agentSession)
  );
});

test('a core row with no stored classification falls back to its folder', () => {
  const folder = 'C:\\Users\\me\\AppData\\Roaming\\Mixdog\\workspace\\unclassified';
  const [inTasks, inProject] = summariesOfThreadRows(
    [row('t_a', { cwd: folder }), row('t_b', { cwd: 'C:\\Repo' })],
    {},
    {},
    folder
  );
  assert.equal(inTasks.classification, 'task');
  assert.equal(inProject.classification, 'project');
  assert.equal(inProject.projectPath, 'C:\\Repo');
  // The same rows as Node holds them (no `desktopSession`) classify identically.
  const held = (id, cwd) => ({ ...row(id, { cwd }), classification: undefined });
  const node = desktopSessionSummaries([held('t_a', folder), held('t_b', 'C:\\Repo')], {}, {}, folder);
  assert.deepEqual(
    [inTasks, inProject].map((summary) => [summary.classification, summary.projectPath]),
    node.map((summary) => [summary.classification, summary.projectPath])
  );
});

test('a core row keeps its incoming tail, so an unread pill counts the messages past the cursor', () => {
  const [kept, none] = summariesOfThreadRows([
    row('t_home', { readMessageCount: 2, incomingTail: [3, 5, 7, 'x', -1] }),
    row('t_plain', {}),
  ]);
  assert.deepEqual(kept.incomingTail, [3, 5, 7]);
  assert.equal('incomingTail' in none, false);
});

test('a list read again keeps the summary object of every row that did not change', () => {
  const summaries = createThreadRowSummaries();
  const [a, b] = [row('t_a', { incomingTail: [3] }), row('t_b', {})];
  const first = summaries([a, b]);
  const second = summaries([{ ...b, title: 'Renamed' }, a]);
  assert.equal(second[1], first[0], 'unchanged, whatever its place');
  assert.equal(second[0].title, 'Renamed');
  assert.equal(first[1].title, 'Titled', 'the earlier list is not written to');
});

test('a kept summary follows the rows it is read with: always what a fresh read of the list gives', () => {
  const summaries = createThreadRowSummaries();
  const lead = row('t_lead', { sourceType: 'lead', sourceName: 'agent:a1@home' });
  const child = row('t_child', { owner: 'agent', parentSessionId: 't_lead' });
  const grandchild = row('t_grandchild', { visibility: 'agent-only', ownerSessionId: 't_child' });
  const unlisted = row('not an id!', {});
  const readWith = (list) => Object.fromEntries(list.map((summary) => [summary.id, summary.readWith]));
  const lists = [
    [child, grandchild],
    [lead, child, grandchild, unlisted],
    [{ ...lead, sourceName: '' }, child, grandchild],
    [lead, { ...child, parentSessionId: '' }, grandchild],
  ];
  const seen = lists.map((list) => {
    const kept = summaries(list);
    assert.deepEqual(kept, summariesOfThreadRows(list));
    return readWith(kept);
  });
  assert.equal(seen[0].t_grandchild, undefined);
  assert.deepEqual([seen[1].t_child, seen[1].t_grandchild], ['t_lead', 't_child']);
  assert.equal(seen[2].t_grandchild, undefined);
  assert.equal(seen[3].t_grandchild, undefined);
});
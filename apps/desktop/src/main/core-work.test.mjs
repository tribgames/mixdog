import assert from 'node:assert/strict';
import test from 'node:test';

import { observeCoreWork } from './core-work.ts';
import { createProtocolConnection } from './protocol/connection.ts';

const HOUR = 60 * 60 * 1000;

function coreClient() {
  const sections = new Map();
  const changes = new Set();
  const events = new Set();
  const change = (value) => {
    for (const listener of [...changes]) listener(value);
  };
  const emit = (value) => {
    for (const listener of [...events]) listener(value);
  };
  return {
    status: { state: 'ready' },
    store: {
      section: (section) => sections.get(section),
      sections: (section) => (sections.has(section) ? [sections.get(section)] : []),
      appFeed: () => ({ epoch: 'core-1' }),
      subscribe: (listener) => {
        changes.add(listener);
        return () => changes.delete(listener);
      },
    },
    on: (listener) => {
      events.add(listener);
      return () => events.delete(listener);
    },
    call: async () => ({}),
    notify: () => undefined,
    subscribeApp: async () => undefined,
    pendingServerRequests: () => [],
    close: async () => undefined,
    /** The running jobs, by their starts. */
    hold: (starts) => {
      const jobs = starts?.map((startedAt, index) => ({ taskId: `task-${index}`, command: 'npm run dev', startedAt }));
      if (!jobs) return sections.delete('hostShellJobs');
      const value = { count: jobs.length, elapsedLabel: '', jobs, orphaned: [] };
      return sections.set('hostShellJobs', { section: 'hostShellJobs', key: null, revision: 1, value });
    },
    change,
    emit,
  };
}

async function observed({ jobs = null } = {}) {
  const core = coreClient();
  if (jobs !== null) core.hold(jobs);
  const connection = createProtocolConnection({ open: async () => core });
  await connection.start();
  let roster;
  let until = 0;
  const ended = [];
  const off = observeCoreWork({
    connection,
    subscribeSessions: (listener) => {
      roster = listener;
      return () => {
        roster = null;
      };
    },
    holdUntil: (next) => {
      until = next;
    },
    turnEnded: (sessionId) => ended.push(sessionId),
  });
  const notify = (method, params) => core.emit({ type: 'notification', notification: { method, params } });
  return {
    core,
    ended,
    off,
    until: () => until,
    working: () => until > Date.now(),
    roster: (...rows) => roster?.(rows),
    jobs: (...starts) => {
      core.hold(starts);
      core.change({ type: 'section', section: 'hostShellJobs', key: null });
    },
    row: (id, leadWorking, more = {}) => notify('thread/summary/updated', { thread: { id, leadWorking, ...more } }),
    notify,
    status: (state) => core.emit({ type: 'status', status: { state } }),
    appFeed: (state) => core.change({ type: 'subscription', feedId: 'app', state }),
  };
}

test('a turn, an agent or a background job is work, until the last of them ends', async () => {
  const t = await observed();
  assert.equal(t.working(), false);
  t.roster({ id: 'a', working: true, leadWorking: true }, { id: 'b' });
  assert.equal(t.until(), Infinity, 'a turn, without a limit');
  t.roster({ id: 'a', working: true, agentWorking: true }, { id: 'b' });
  assert.equal(t.until(), Infinity, 'an agent, without a limit');
  t.jobs(Date.now());
  assert.equal(t.until(), Infinity, 'a job beside an agent does not limit it');
  t.roster({ id: 'a' }, { id: 'b' });
  assert.equal(t.working(), true, 'a background job');
  t.jobs();
  assert.equal(t.working(), false);
});

test('a background job is work for two hours from its own start, not from when main first saw it', async () => {
  const now = Date.now();
  const t = await observed({ jobs: [now - 1.5 * HOUR] });
  assert.equal(t.until(), now + 0.5 * HOUR);
  t.jobs(now - 3 * HOUR);
  assert.equal(t.working(), false, 'a forgotten server');
  t.jobs(now, now - 3 * HOUR);
  assert.equal(t.until(), now + 2 * HOUR, 'a new job beside it');
  t.jobs(now - 3 * HOUR);
  t.roster({ id: 'a', working: true, leadWorking: true });
  assert.equal(t.until(), Infinity, 'a new turn beside it');
  t.roster({ id: 'a' });
  assert.equal(t.working(), false);
});

test('a core that cannot be heard holds nothing; the link back with nothing missed holds again', async () => {
  const t = await observed();
  t.roster({ id: 'a', working: true });
  t.status('reconnecting');
  assert.equal(t.working(), false);
  t.status('ready');
  assert.equal(t.working(), false, 'the app feed is not back yet');
  t.appFeed('restored');
  assert.equal(t.working(), true);
  t.appFeed('lost');
  assert.equal(t.working(), false);
});

test('a restarted core is work only by what it says itself', async () => {
  const t = await observed({ jobs: [Date.now()] });
  t.roster({ id: 'a', working: true, leadWorking: true });
  t.status('reconnecting');
  t.core.hold(null);
  t.status('ready');
  t.core.change({ type: 'appSnapshot' });
  t.appFeed('restored');
  assert.equal(t.working(), false);
  t.row('a', false);
  assert.deepEqual(t.ended, [], 'the turn the old core ran did not end here');
  t.roster({ id: 'a', working: true });
  assert.equal(t.working(), true);
});

test('a session’s own turn is told ended once, at its end', async () => {
  const t = await observed();
  t.row('a', false);
  t.row('a', true);
  t.row('a', true, { awaitingApproval: true });
  t.row('a', true, { awaitingQuestion: true });
  assert.deepEqual(t.ended, [], 'started, or waiting for an answer');
  t.row('a', false, { agentWorking: true });
  t.row('a', false, { agentWorking: false });
  assert.deepEqual(t.ended, ['a'], 'its agents’ work is not its turn');
});

test('a turn that ran before main started to look is told ended too', async () => {
  const t = await observed();
  t.roster({ id: 'a', working: true, leadWorking: true }, { id: 'b', working: true, agentWorking: true });
  t.row('a', false);
  t.row('b', false);
  assert.deepEqual(t.ended, ['a']);
});

test('a deleted or unlisted session tells no end', async () => {
  const t = await observed();
  t.row('a', true);
  t.row('b', true);
  t.notify('thread/deleted', { threadId: 'a' });
  t.notify('thread/unlisted', { threadId: 'b' });
  t.row('a', false);
  t.row('b', false);
  assert.deepEqual(t.ended, []);
});

test('an archived session tells no end of the turn it still runs; one taken out of the archive does', async () => {
  const t = await observed();
  t.row('a', true);
  t.notify('thread/archived', { threadId: 'a' });
  t.row('a', false, { archived: true });
  t.row('a', true, { archived: true });
  t.roster({ id: 'a', working: true, leadWorking: true, archived: true });
  assert.equal(t.until(), Infinity, 'its turn still is work');
  t.row('a', false, { archived: true });
  t.row('b', true);
  t.row('b', false, { archived: true });
  assert.deepEqual(t.ended, []);

  t.notify('thread/unarchived', { threadId: 'a' });
  t.roster({ id: 'a', working: true, leadWorking: true });
  t.row('a', false);
  assert.deepEqual(t.ended, ['a']);
});

test('nothing is heard after the removal', async () => {
  const t = await observed();
  t.row('a', true);
  t.off();
  t.row('a', false);
  t.jobs(Date.now());
  t.roster({ id: 'a', working: true });
  assert.deepEqual(t.ended, []);
  assert.equal(t.working(), false);
});

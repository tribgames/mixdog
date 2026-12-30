import assert from 'node:assert/strict';
import test from 'node:test';
import { createPhoneSections } from './phone-sections.ts';
import {
  createSectionStore,
  sectionsSourceFromFoldStore as source,
} from '../../desktop/src/renderer/section-store-model.ts';

type Listener = (event: any) => void;
const flush = async () => {
  for (let i = 0; i < 8; i++) await Promise.resolve();
};
function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function client(name: string) {
  const events = new Set<Listener>();
  const changes = new Set<Listener>();
  const entries = new Map<string, any>();
  const calls: Array<{ method: string; params: any }> = [];
  const fake = {
    name,
    events,
    changes,
    entries,
    calls,
    status: { state: 'ready' },
    answer: (_method: string, _params: any): Promise<unknown> => Promise.resolve({ ok: true }),
    call(method: string, params: any) {
      calls.push({ method, params });
      return fake.answer(method, params);
    },
    on(listener: Listener) {
      events.add(listener);
      return () => {
        events.delete(listener);
      };
    },
    store: {
      sections: (section: string) => [...entries.values()].filter((entry) => entry.section === section),
      section: (section: string, key: string | null = null) => entries.get(`${section}:${key}`),
      appFeed: () => ({ epoch: name, seq: 1 }),
      subscribe(listener: Listener) {
        changes.add(listener);
        return () => {
          changes.delete(listener);
        };
      },
    },
    emit(event: any) {
      for (const listener of [...events]) listener(event);
    },
    change(change: any) {
      for (const listener of [...changes]) listener(change);
    },
    statusTo(state: string) {
      fake.status.state = state;
      fake.emit({ type: 'status', status: { state } });
    },
    notice(method: string, params: any) {
      fake.emit({ type: 'notification', notification: { method, params } });
    },
    section(value: string) {
      const entry = { section: 'config', key: 'notifications', revision: 1, value };
      entries.set('config:notifications', entry);
      fake.change({ type: 'section', section: 'config', key: 'notifications' });
    },
  };
  return fake;
}
type FakeClient = ReturnType<typeof client>;

// onClient is the real boot's handover boundary. Its first start promise may settle after a replacement already arrived.
function boot(first?: FakeClient) {
  let current = first;
  const listeners = new Set<(client: FakeClient) => void>();
  const resets = new Set<() => void>();
  const waiting = deferred<{ client: FakeClient }>();
  return {
    listeners,
    resets,
    onPairingReset(listener: () => void) {
      resets.add(listener);
      return () => void resets.delete(listener);
    },
    resetPairing() {
      current = undefined;
      for (const reset of [...resets]) reset();
    },
    start: () => (current ? Promise.resolve({ client: current }) : waiting.promise),
    client: () => current,
    onClient(listener: (client: FakeClient) => void) {
      listeners.add(listener);
      if (current) listener(current);
      return () => {
        listeners.delete(listener);
      };
    },
    replace(next: FakeClient) {
      current = next;
      for (const listener of [...listeners]) listener(next);
    },
    settleStart(value: FakeClient) {
      waiting.resolve({ client: value });
    },
  };
}
const sections = (value: ReturnType<typeof boot>) =>
  createPhoneSections(value as unknown as Parameters<typeof createPhoneSections>[0], source);
const watchCalls = (value: FakeClient) => value.calls.filter(({ method }) => method === 'fs/watch');

test('installed phone re-pairs in the same page: all existing listeners move to the new client', async () => {
  const a = client('old');
  a.section('old settings');
  const b = client('new');
  b.section('new settings');
  const phone = boot(a);
  const api = sections(phone);
  const rendered = createSectionStore(api);
  const pushes: any[] = [],
    files: any[] = [],
    logins: any[] = [],
    lost: any[] = [];
  const stops = [
    api.subscribe((v) => pushes.push(v)),
    api.subscribeFsChanged((v) => files.push(v)),
    api.subscribeLoginUpdated((v) => logins.push(v)),
    api.subscribeLoginFeedLost((v) => lost.push(v)),
  ];
  await flush();
  a.notice('login/updated', { flowId: 'old-flow', state: 'pending' });
  const lateEvents = [...a.events],
    lateChanges = [...a.changes];
  phone.resetPairing();
  assert.equal(
    a.events.size + a.changes.size,
    0,
    'unpairing releases the old client without waiting for a replacement'
  );
  phone.replace(b); // Installed pairing UI only removes its overlay; api and subscriber identities stay unchanged.
  assert.equal(
    rendered.get('config', 'notifications')?.value,
    'new settings',
    'the existing renderer store adopts the new client even at the same revision'
  );
  assert.equal(a.events.size + a.changes.size, 0, 'old client subscriptions released');
  assert.deepEqual(pushes.at(-2), { kind: 'replace', stage: 'commit', epoch: 'new' });
  assert.ok(
    pushes.some(
      (v) => v.kind === 'replace' && v.stage === 'chunk' && v.entries.some((e: any) => e.value === 'new settings')
    )
  );
  assert.deepEqual(await api.loginFeed('old-flow'), { state: 'pending', lost: true });
  assert.deepEqual(lost, [{ flowId: 'old-flow' }]);
  const beforeLate = [pushes.length, files.length, logins.length, lost.length];
  for (const listener of lateEvents) {
    listener({ type: 'status', status: { state: 'ready' } });
    listener({ type: 'notification', notification: { method: 'fs/changed', params: { watchId: 'stale' } } });
    listener({ type: 'notification', notification: { method: 'login/updated', params: { flowId: 'stale' } } });
  }
  for (const listener of lateChanges) listener({ type: 'appSnapshot' });
  assert.deepEqual(
    [pushes.length, files.length, logins.length, lost.length],
    beforeLate,
    'queued old callbacks cannot leak across handover'
  );
  b.section('latest');
  b.notice('fs/changed', { watchId: 'project-1', changedPaths: ['a.ts'], kind: 'write' });
  b.notice('login/updated', { flowId: 'new-flow', state: 'done' });
  assert.equal(pushes.at(-1).changes[0].entry.value, 'latest');
  assert.deepEqual(files, [{ watchId: 'project-1', changedPaths: ['a.ts'], kind: 'write' }]);
  assert.deepEqual(logins.at(-1), { flowId: 'new-flow', state: 'done' });
  assert.deepEqual(await api.loginFeed('new-flow'), { state: 'done', lost: false });
  assert.equal((await api.snapshot()).entries[0].value, 'latest');
  for (const stop of stops) stop();
  rendered.dispose();
  assert.equal(
    b.events.size + b.changes.size + phone.listeners.size + phone.resets.size,
    0,
    'last unsubscribe releases every observer'
  );
});

test('ordinary redial restores each active project watch once; unwatch and project change release ownership', async () => {
  const a = client('a'),
    phone = boot(a),
    api = sections(phone);
  const params = { watchId: 'project-1', path: 'D:\\workspace\\한 글', recursive: true };
  assert.deepEqual(await api.call('fs/watch', params), { ok: true });
  assert.equal(watchCalls(a).length, 1, 'no duplicate initial watch');
  a.statusTo('reconnecting');
  a.statusTo('ready');
  a.statusTo('ready');
  await flush();
  assert.deepEqual(
    watchCalls(a).map(({ params }) => params),
    [params, params]
  );
  await api.call('fs/unwatch', { watchId: 'project-1' });
  await api.call('fs/watch', { watchId: 'project-2', path: '/other', recursive: false });
  a.statusTo('reconnecting');
  a.statusTo('ready');
  await flush();
  assert.deepEqual(
    watchCalls(a).map(({ params }) => params.watchId),
    ['project-1', 'project-1', 'project-2', 'project-2']
  );
  await api.call('fs/unwatch', { watchId: 'project-2' });
  assert.equal(phone.listeners.size + a.events.size, 0);
});

test('client replacement replays active watches and leaves released ones behind', async () => {
  const a = client('a'),
    b = client('b'),
    phone = boot(a),
    api = sections(phone);
  await api.call('fs/watch', { watchId: 'kept', path: '/kept' });
  await api.call('fs/watch', { watchId: 'gone', path: '/gone' });
  await api.call('fs/unwatch', { watchId: 'gone' });
  phone.replace(b);
  await flush();
  assert.deepEqual(
    watchCalls(b).map(({ params }) => params.watchId),
    ['kept']
  );
  assert.equal(a.events.size, 0);
  await api.call('fs/unwatch', { watchId: 'kept' });
  assert.equal(b.events.size + phone.listeners.size, 0);
});

test('scoped section feeds fold notifications into the section store, survive appSnapshot, replay on reconnect/handover, and handle absent', async () => {
  const a = client('a');
  const b = client('b');
  const phone = boot(a);
  const api = sections(phone);
  const rendered = createSectionStore(api);
  await rendered.ready();

  // Subscribing to `media:jobs` folds `feed/snapshot` (with `fromSnapshot`) and live `media/job/updated` frames.
  assert.deepEqual(await api.call('feed/subscribe', { feedId: 'media:jobs' }), { absent: false });
  a.emit({
    type: 'notification',
    notification: {
      method: 'feed/snapshot',
      feed: { id: 'media:jobs', epoch: 'e1', seq: 1 },
      params: {
        feedId: 'media:jobs',
        state: {
          sections: [
            {
              section: 'mediaJobs',
              key: 'job-old',
              revision: 1,
              value: { id: 'job-old', status: 'failed', error: 'old' },
            },
          ],
        },
      },
    },
  });
  assert.equal(rendered.get('mediaJobs', 'job-old')?.fromSnapshot, true);
  a.emit({
    type: 'notification',
    notification: {
      method: 'media/job/updated',
      feed: { id: 'media:jobs', epoch: 'e1', seq: 2 },
      params: {
        section: 'mediaJobs',
        key: 'job-live',
        revision: 1,
        value: { id: 'job-live', status: 'running', progress: 40 },
      },
    },
  });
  assert.deepEqual(rendered.get('mediaJobs', 'job-live')?.value, { id: 'job-live', status: 'running', progress: 40 });
  assert.equal(rendered.get('mediaJobs', 'job-live')?.fromSnapshot, undefined);

  // An appSnapshot replace keeps held scoped entries intact.
  a.change({ type: 'appSnapshot' });
  assert.deepEqual(rendered.get('mediaJobs', 'job-live')?.value, { id: 'job-live', status: 'running', progress: 40 });
  assert.ok((await api.snapshot()).entries.some((e) => e.section === 'mediaJobs' && e.key === 'job-live'));

  // Reconnect replays `media:jobs`.
  a.statusTo('reconnecting');
  a.statusTo('ready');
  await flush();
  assert.equal(
    a.calls.filter((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:jobs').length,
    2,
    'reconnect replays scoped feed'
  );

  // Client handover replays `media:jobs` on the replacement client and folds its snapshot.
  phone.replace(b);
  await flush();
  assert.equal(
    b.calls.filter((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:jobs').length,
    1,
    'handover replays scoped feed on replacement client'
  );
  b.emit({
    type: 'notification',
    notification: {
      method: 'feed/snapshot',
      feed: { id: 'media:jobs', epoch: 'e2', seq: 1 },
      params: {
        feedId: 'media:jobs',
        state: {
          sections: [
            {
              section: 'mediaJobs',
              key: 'job-live',
              revision: 2,
              value: { id: 'job-live', status: 'done', progress: 100 },
            },
          ],
        },
      },
    },
  });
  assert.equal(rendered.get('mediaJobs', 'job-old'), undefined, 'snapshot diff evicts stale entries');
  assert.deepEqual(rendered.get('mediaJobs', 'job-live')?.value, { id: 'job-live', status: 'done', progress: 100 });

  // Absent feed returns `{ absent: true }` without leaving a watch behind.
  const absentError = Object.assign(new Error('invalid params'), {
    detail: { kind: 'rpc', data: { reason: 'invalidParams' } },
  });
  b.answer = async (method, params) => {
    if (method === 'feed/subscribe' && params.feedId === 'media:missing') throw absentError;
    return { ok: true };
  };
  assert.deepEqual(await api.call('feed/subscribe', { feedId: 'media:missing' }), { absent: true });

  // Unsubscribing drops held entries and releases observers.
  await api.call('feed/unsubscribe', { feedId: 'media:jobs' });
  assert.equal(rendered.get('mediaJobs', 'job-live'), undefined);
  rendered.dispose();
  assert.equal(b.events.size + b.changes.size + phone.listeners.size, 0);
});

import assert from 'node:assert/strict';
import test from 'node:test';

import { HANDOFF_WINDOW_MS, probeOnce, waitAdoption, waitReady } from './deploy-readiness.mjs';

const discovery = (overrides = {}) =>
  JSON.stringify({
    pid: 20,
    core: { state: 'serving', rpc: { port: 4100 }, control: { port: 4101 }, instanceId: 'new', ...overrides.core },
    endpoints: { session: { token: 'tok' } },
    ...overrides.top,
  });

const reader = (text) => async () => {
  if (text === null) throw Object.assign(new Error('absent'), { code: 'ENOENT' });
  return text;
};

const answering = (body, status = 200) => {
  const asked = [];
  const fetchImpl = async (url, init) => {
    asked.push({ url, authorization: init.headers.authorization });
    return { ok: status >= 200 && status < 300, status, json: async () => body };
  };
  return { asked, fetchImpl };
};

const serving = { state: 'serving', version: '1.5.0', instanceId: 'new', clients: 1 };
const opened = [];
const openSession = async (doc, version) => opened.push([doc.rpcPort, version]);

test('ready means serving the expected version over an authenticated status, with a session that answers', async () => {
  const { asked, fetchImpl } = answering(serving);
  const answer = await probeOnce({
    runtimeRoot: 'rt',
    version: '1.5.0',
    fetchImpl,
    openSession,
    read: reader(discovery()),
  });
  assert.equal(answer.ready, true);
  assert.deepEqual(asked, [{ url: 'http://127.0.0.1:4101/mgmt/status', authorization: 'Bearer tok' }]);
  assert.deepEqual(opened.at(-1), [4100, '1.5.0']);
});

test('a published pid is not readiness: a blocked core, the previous core, or one whose session fails is not ready', async () => {
  const { fetchImpl } = answering(serving);
  const probe = (text, extra = {}) =>
    probeOnce({ runtimeRoot: 'rt', version: '1.5.0', fetchImpl, openSession, read: reader(text), ...extra });
  assert.equal((await probe(null)).ready, false);
  assert.match((await probe(discovery({ core: { state: 'blocked' } }))).reason, /blocked/);
  assert.match((await probe(discovery(), { otherThanPid: 20 })).reason, /previous core/);
  const failing = await probe(discovery(), {
    openSession: async () => {
      throw new Error('versionRefused');
    },
  });
  assert.equal(failing.ready, false);
  assert.match(failing.reason, /opened no session/);
});

test('a core of another version or one refusing the published token fails at once instead of being waited for', async () => {
  const older = answering({ ...serving, version: '1.4.9' });
  const versioned = await probeOnce({
    runtimeRoot: 'rt',
    version: '1.5.0',
    ...older,
    openSession,
    read: reader(discovery()),
  });
  assert.equal(versioned.terminal, true);
  const refusing = answering({}, 401);
  const refused = await probeOnce({
    runtimeRoot: 'rt',
    version: '1.5.0',
    ...refusing,
    openSession,
    read: reader(discovery()),
  });
  assert.equal(refused.terminal, true);
});

test('the wait ends when the new core serves, and gives up at its limit with the last reason', async () => {
  let clock = 0;
  const texts = [discovery({ core: { state: 'booting' } }), discovery({ core: { state: 'migrating' } }), discovery()];
  const read = async () => texts[Math.min(texts.length - 1, Math.floor(clock / 250))];
  const { fetchImpl } = answering(serving);
  const sleep = async (ms) => {
    clock += ms;
  };
  const ready = await waitReady({
    runtimeRoot: 'rt',
    version: '1.5.0',
    fetchImpl,
    openSession,
    read,
    now: () => clock,
    sleep,
    timeoutMs: 5_000,
  });
  assert.equal(ready.ready, true);
  assert.equal(clock, 500);

  clock = 0;
  const stuck = await waitReady({
    runtimeRoot: 'rt',
    version: '1.5.0',
    fetchImpl,
    openSession,
    read: reader(discovery({ core: { state: 'blocked' } })),
    now: () => clock,
    sleep,
    timeoutMs: 1_000,
  });
  assert.equal(stuck.ready, false);
  assert.match(stuck.reason, /blocked/);
});

test('a session that answers after the status used most of the time is not ready: the deadline is shared, not restarted', async () => {
  let clock = 0;
  const slowStatus = async () => {
    clock += 900;
    return { ok: true, status: 200, json: async () => serving };
  };
  const lateSession = async () => {
    clock += 500;
  };
  const answer = await waitReady({
    runtimeRoot: 'rt',
    version: '1.5.0',
    fetchImpl: slowStatus,
    openSession: lateSession,
    read: reader(discovery()),
    now: () => clock,
    sleep: async (ms) => {
      clock += ms;
    },
    timeoutMs: 1_000,
  });
  assert.equal(answer.ready, false);
  assert.match(answer.reason, /after the deadline/);
});

const RELEASED = Date.parse('2026-05-01T10:00:00.000Z');
const line = (event, pid, at) => JSON.stringify({ schemaVersion: 1, at: new Date(at).toISOString(), event, pid });

/** The desktop diagnostics log as `texts` holds it, by path, at the clock's time (each a function of it). */
function diagnosticsAt(clock, texts) {
  return async (path) => {
    const text = texts[path]?.(clock.now);
    if (text === undefined) throw Object.assign(new Error('absent'), { code: 'ENOENT' });
    return text;
  };
}

const adoption = (clock, texts, extra = {}) =>
  waitAdoption({
    diagnostics: 'log.jsonl',
    pid: 20,
    releasedAt: RELEASED,
    now: () => clock.now,
    sleep: async (ms) => {
      clock.now += ms;
    },
    read: diagnosticsAt(clock, texts),
    alive: () => true,
    ...extra,
  });

test('a released core is kept once the new app reports adopting it, found in the log or the one it rotated to', async () => {
  const clock = { now: RELEASED };
  const adopted = await adoption(clock, {
    'log.jsonl': (now) =>
      [
        line('desktop-core-released', 20, RELEASED - 2_000),
        now >= RELEASED + 3_000 ? line('desktop-core-adopted', 20, RELEASED + 3_000) : '',
      ].join('\n'),
  });
  assert.equal(adopted.adopted, true);
  assert.equal(clock.now, RELEASED + 3_000, 'taken as soon as the app wrote it');

  clock.now = RELEASED;
  const rotated = await adoption(clock, {
    'log.jsonl.1': () => line('desktop-core-adopted', 20, RELEASED + 500),
    'log.jsonl': () => line('window-shown', 99, RELEASED + 600),
  });
  assert.equal(rotated.adopted, true);
});

test('an unchanged pid with no adoption reported is not a kept core: it is not kept when the window runs out or the core ends', async () => {
  // The previous app adopted the same core before it released it, and the new app adopted nothing (refused).
  const texts = {
    'log.jsonl': () =>
      [
        line('desktop-core-adopted', 20, RELEASED - 60_000),
        line('desktop-core-released', 20, RELEASED - 1_000),
        line('desktop-core-adopted', 21, RELEASED + 1_000),
      ].join('\n'),
  };
  const clock = { now: RELEASED + 5_000 };
  const lapsed = await adoption(clock, texts);
  assert.equal(lapsed.adopted, false);
  assert.match(lapsed.reason, /no adoption of core 20 within its handoff window/);
  assert.equal(clock.now, RELEASED + HANDOFF_WINDOW_MS);

  clock.now = RELEASED + 5_000;
  const ended = await adoption(clock, texts, { alive: () => false });
  assert.equal(ended.adopted, false);
  assert.match(ended.reason, /core 20 ended without the new app adopting it/);
  assert.equal(clock.now, RELEASED + 5_000, 'no wait once the core is gone');
});

test('a core that answers its status but never answers the session call is not ready at the deadline', {
  timeout: 5_000,
}, async () => {
  const { fetchImpl } = answering(serving);
  let aborted = false;
  const answer = await waitReady({
    runtimeRoot: 'rt',
    version: '1.5.0',
    fetchImpl,
    read: reader(discovery()),
    openSession: (_doc, _version, signal) =>
      new Promise(() => {
        signal?.addEventListener('abort', () => {
          aborted = true;
        });
      }),
    timeoutMs: 200,
  });
  assert.equal(answer.ready, false);
  assert.match(answer.reason, /opened no session: the protocol session gave no answer within \d+ ms/);
  assert.equal(aborted, true, 'the hung session is closed');
});

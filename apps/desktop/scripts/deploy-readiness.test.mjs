import assert from 'node:assert/strict';
import test from 'node:test';

import { probeOnce, waitReady } from './deploy-readiness.mjs';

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

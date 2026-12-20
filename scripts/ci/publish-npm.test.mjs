import assert from 'node:assert/strict';
import test from 'node:test';

import { alreadyPublished, confirmPublished, untilPublished } from './publish-npm.mjs';

const PKG = { name: 'mixdog', version: '1.5.1', integrity: 'sha512-verified==' };

// npm answered the publish of 1.5.0 with "being processed" and served the version four minutes later; the release failed on
// the one lookup made at once.
test('a publish npm has accepted is confirmed once the registry serves it', async () => {
  const answers = [false, false, true];
  let waits = 0;
  await untilPublished(
    async () => answers.shift(),
    async () => {
      waits += 1;
    }
  );
  assert.equal(waits, 2);
  assert.deepEqual(answers, []);
});

test('a version served with other bytes ends the wait as an error', async () => {
  await assert.rejects(
    untilPublished(
      async () => {
        throw new Error('occupied');
      },
      async () => assert.fail('no wait follows the error')
    ),
    /occupied/
  );
});

test('transient registry 5xx, 429, timeout and network errors keep polling until the version appears', async () => {
  const networkError = Object.assign(new TypeError('fetch failed'), { cause: new Error('ECONNRESET') });
  const timeoutError = Object.assign(new Error('The operation was aborted due to timeout'), { name: 'TimeoutError' });
  const steps = [
    async () => ({ status: 404, ok: false }),
    async () => ({ status: 502, ok: false }),
    async () => ({ status: 503, ok: false }),
    async () => ({ status: 429, ok: false }),
    async () => {
      throw networkError;
    },
    async () => {
      throw timeoutError;
    },
    async () => ({
      status: 200,
      ok: true,
      json: async () => ({ name: PKG.name, version: PKG.version, dist: { integrity: PKG.integrity } }),
    }),
  ];
  let waits = 0;
  await untilPublished(
    () => alreadyPublished(PKG, () => steps.shift()()),
    async () => {
      waits += 1;
    }
  );
  assert.equal(waits, 6);
  assert.deepEqual(steps, []);
});

test('non-transient registry failures (4xx, redirect, integrity mismatch) stop the poll immediately', async () => {
  const redirectError = Object.assign(new TypeError('fetch failed'), { cause: new Error('unexpected redirect') });
  const fatalCases = [
    {
      label: 'HTTP 403',
      fetchImpl: async () => ({ status: 403, ok: false }),
      pattern: /HTTP 403/,
    },
    {
      label: 'unexpected redirect',
      fetchImpl: async () => {
        throw redirectError;
      },
      pattern: /fetch failed/,
    },
    {
      label: 'integrity mismatch',
      fetchImpl: async () => ({
        status: 200,
        ok: true,
        json: async () => ({ name: PKG.name, version: PKG.version, dist: { integrity: 'sha512-other==' } }),
      }),
      pattern: /occupied/,
    },
  ];
  for (const { label, fetchImpl, pattern } of fatalCases) {
    await assert.rejects(
      untilPublished(
        () => alreadyPublished(PKG, fetchImpl),
        async () => assert.fail(`no wait follows ${label}`)
      ),
      pattern
    );
  }
});

// Deploy's confirm-npm, after the release: the same wait, held to the integrity publish-npm handed out.
test('the confirmation after the release waits for the published integrity and refuses a malformed request', async () => {
  const seen = [];
  const answers = [false, true];
  let waits = 0;
  await confirmPublished(
    PKG.version,
    PKG.integrity,
    async (pkg) => {
      seen.push(pkg);
      return answers.shift();
    },
    async () => {
      waits += 1;
    }
  );
  assert.equal(waits, 1);
  assert.deepEqual(seen, [
    { name: 'mixdog', version: PKG.version, integrity: PKG.integrity },
    { name: 'mixdog', version: PKG.version, integrity: PKG.integrity },
  ]);
  const never = async () => assert.fail('no registry lookup for a malformed request');
  await assert.rejects(confirmPublished('v1.5.1', PKG.integrity, never), /release version/);
  await assert.rejects(confirmPublished(PKG.version, '', never), /integrity/);
});

import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserProfileHostMethods } from './profile-host-methods.ts';

function methods(importProfile, extra = {}) {
  const logged = [];
  const host = createBrowserProfileHostMethods({
    profileImporter: { importProfile },
    cookieAutoImport: null,
    sendToRenderer: () => {},
    onDiagnostic: (event, data) => logged.push({ event, ...data }),
    ...extra,
  });
  return { host, logged };
}

const REQUEST = {
  jobId: 'job-12345678',
  sourceId: 'chrome',
  profileId: 'Default',
  items: ['passwords', 'cookies', 'history'],
  administratorApproved: true,
};

test('refused sign-ins are taken back to their address only once an import brought the cookies over', async () => {
  const run = async (items, result) => {
    const steps = [];
    const importProfile = async () => {
      steps.push('import');
      return { jobId: REQUEST.jobId, counts: {}, errors: {}, ...(await result?.()) };
    };
    const importStarting = () => {
      steps.push('starting');
      return () => steps.push('imported');
    };
    await methods(importProfile, { importStarting })
      .host.browserImport({ ...REQUEST, items })
      .catch(() => steps.push('failed'));
    return steps;
  };
  assert.deepEqual(await run(['cookies']), ['starting', 'import', 'imported']);
  assert.deepEqual(await run(['passwords']), ['import'], 'saved passwords sign nobody in');
  assert.deepEqual(await run(['cookies'], () => ({ errors: { cookies: 'incomplete' } })), ['starting', 'import']);
  const refuse = () => {
    throw new Error('refused');
  };
  assert.deepEqual(await run(['cookies'], refuse), ['starting', 'import', 'failed']);
});

test('each failed import kind and a refused import are written to the diagnostics log', async () => {
  const partial = methods(async () => ({
    jobId: REQUEST.jobId,
    counts: { passwords: 0, cookies: 3, history: 40 },
    errors: { passwords: 'Elevation was cancelled or failed.', cookies: 'Cookie import incomplete.' },
  }));
  await partial.host.browserImport(REQUEST);
  assert.deepEqual(partial.logged, [
    { event: 'browser-import-item-failed', item: 'passwords', count: 0, error: 'Elevation was cancelled or failed.' },
    { event: 'browser-import-item-failed', item: 'cookies', count: 3, error: 'Cookie import incomplete.' },
  ]);

  const refused = methods(async () => {
    throw new Error('Browser close request failed.');
  });
  await assert.rejects(refused.host.browserImport(REQUEST), /Browser close request failed/);
  assert.deepEqual(refused.logged, [
    { event: 'browser-import-failed', items: REQUEST.items, error: 'Browser close request failed.' },
  ]);
});

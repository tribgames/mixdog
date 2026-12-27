import assert from 'node:assert/strict';
import test from 'node:test';
import { desktopIdentity } from './desktop-identity.ts';

test('installed Mixdog retains its registered product identity; dev/probes cannot collide', () => {
  assert.deepEqual(desktopIdentity('installed'), { appId: 'io.mixdog.desktop', name: 'Mixdog' });
  const identities = ['installed', 'development', 'probe'].map(desktopIdentity);
  assert.equal(new Set(identities.map((identity) => identity.appId)).size, 3);
  assert.equal(new Set(identities.map((identity) => identity.name)).size, 3);
  assert.equal(desktopIdentity('development').name, 'Mixdog Dev');
  assert.equal(desktopIdentity('probe').name, 'Mixdog Notification Test');
});

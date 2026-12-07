import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement'],
});
test.after(() => dom.window.close());

const CORGI = { kind: 'mascot', species: 'corgi', accessory: 'glasses', expression: 'happy', color: '#5b9bff' };

test('only the latest read publishes; a write invalidates reads still pending', async (t) => {
  const { readLeadAvatar, setLeadAvatar, leadAvatar, resetLeadAvatar: reset } = await import('./lead-avatar-store.ts');
  reset();
  t.after(reset);
  const SHEPHERD = { kind: 'mascot', species: 'shepherd', accessory: 'none', expression: 'calm', color: '#f06a5f' };
  const pending = [];
  const api = {
    invokeCapability: ({ capability }) =>
      capability === 'getLeadAppearance'
        ? new Promise((resolve) => pending.push((avatar) => resolve({ value: { avatar } })))
        : Promise.resolve({ value: null }),
  };
  // Two overlapping reads resolving out of order: the older answer arrives last.
  const older = readLeadAvatar(api);
  const newer = readLeadAvatar(api);
  pending[1](CORGI);
  await newer;
  assert.equal(leadAvatar().species, 'corgi');
  pending[0](SHEPHERD);
  await older;
  assert.equal(leadAvatar().species, 'corgi', 'the stale read does not overwrite the newer look');
  // A write while a read is pending: the pending read is ignored.
  const read = readLeadAvatar(api);
  setLeadAvatar({ ...SHEPHERD, species: 'husky' });
  pending[2](CORGI);
  await read;
  assert.equal(leadAvatar().species, 'husky', 'the read that began before the write is dropped');
});

import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, { expose: ['Element', 'HTMLElement', 'Node'] });
const { createRoot } = await import('react-dom/client');
const { setStarterGuideBlocking } = await import('../starter-guide-gate.ts');
const { _resetStartupReadsForTest, holdStartupReads, releaseStartupReads } = await import('../startup-reads.ts');
const { useReleaseBanner } = await import('./use-release-banner.ts');
const { SEEN_VERSION_KEY } = await import('./whats-new.ts');

test.after(() => window.close());

const release = (version) => ({ version: `v${version}`, date: '2026-10-12', body: '- notes', items: [] });
const ReleaseBanner = ({ release: shown, onClose }) =>
  React.createElement('button', { type: 'button', className: 'banner', onClick: onClose }, shown.version);

function Probe({ version, load, ranBefore }) {
  const { shown, retire } = useReleaseBanner(version, load, ranBefore);
  return shown ? React.createElement(shown.ReleaseBanner, { release: shown.release, onClose: retire }) : null;
}

const settle = () =>
  act(async () => {
    for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });

/** One launch of `version` with the given stored mark; `boot: null` is a phone, which has no main process. */
async function launch(t, { version, seen, boot = { afterUpdate: true }, ranBefore = false, prepare }) {
  if (seen === undefined) window.localStorage.removeItem(SEEN_VERSION_KEY);
  else if (seen !== null) window.localStorage.setItem(SEEN_VERSION_KEY, seen);
  const acknowledged = [];
  const steps = [];
  let loads = 0;
  window.mixdogDesktop = {
    ...(boot ? { bootContext: { bootId: 'b', processStartedAt: 1, ...boot } } : {}),
    acknowledgeWhatsNew: (acked) => acknowledged.push(acked),
    rendererDiagnostic: (diagnostic) => steps.push(diagnostic.reason ?? diagnostic.event),
  };
  const load = async () => {
    loads += 1;
    return { ReleaseBanner, prepareReleaseBanner: prepare ?? (async () => release(version)) };
  };
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const end = async () => {
    await act(async () => root.unmount());
    container.remove();
  };
  t.after(end);
  await act(async () => root.render(React.createElement(Probe, { version, load, ranBefore })));
  await settle();
  const banner = () => container.querySelector('.banner');
  const close = () => act(async () => banner().click());
  return { acknowledged, steps, banner, close, end, loads: () => loads };
}
const seenVersion = () => window.localStorage.getItem(SEEN_VERSION_KEY);

test('the banner stays pending until it is closed, and then does not come back for that version', async (t) => {
  const first = await launch(t, { version: '4.1.0', seen: '4.0.0' });
  assert.equal(first.banner()?.textContent, 'v4.1.0');
  assert.deepEqual(first.acknowledged, [], 'showing it is not closing it');
  assert.equal(seenVersion(), '4.0.0');
  await first.end();

  const again = await launch(t, { version: '4.1.0', seen: null });
  assert.equal(again.banner()?.textContent, 'v4.1.0', 'left open, it is there at the next launch');
  await again.close();
  assert.equal(again.banner(), null);
  assert.deepEqual(again.acknowledged, ['4.1.0']);
  assert.equal(seenVersion(), '4.1.0');
  assert.deepEqual(again.steps, ['taken', 'shown']);

  const after = await launch(t, { version: '4.1.0', seen: null });
  assert.equal(after.banner(), null);
  assert.equal(after.loads(), 0);
});

test('the banner takes no focus', async (t) => {
  const field = document.createElement('textarea');
  document.body.append(field);
  t.after(() => field.remove());
  field.focus();
  const { banner } = await launch(t, { version: '4.1.5', seen: '4.1.0' });
  assert.ok(banner());
  assert.equal(document.activeElement, field);
});

test('the banner waits behind the starter guide and stays unseen meanwhile', async (t) => {
  setStarterGuideBlocking(true);
  t.after(() => setStarterGuideBlocking(false));
  const { banner, acknowledged, loads } = await launch(t, { version: '5.0.0', seen: '4.9.0' });
  assert.equal(banner(), null);
  assert.equal(loads(), 0);
  assert.deepEqual(acknowledged, []);
  assert.equal(seenVersion(), '4.9.0', 'quitting now leaves it unseen');
  await act(async () => setStarterGuideBlocking(false));
  await settle();
  assert.equal(banner()?.textContent, 'v5.0.0');
  await act(async () => setStarterGuideBlocking(true));
  assert.ok(banner(), 'a tour started later does not take it away');
});

test('the notes load only once the start is over', async (t) => {
  holdStartupReads();
  t.after(() => _resetStartupReadsForTest());
  const { banner, loads } = await launch(t, { version: '5.0.5', seen: '5.0.0' });
  assert.equal(loads(), 0);
  releaseStartupReads();
  await settle();
  assert.equal(banner()?.textContent, 'v5.0.5');
});

test('several versions skipped at once show the newest', async (t) => {
  const { banner } = await launch(t, { version: '5.3.0', seen: '5.0.0' });
  assert.equal(banner()?.textContent, 'v5.3.0');
});

test('a version without notes is acknowledged, since retrying could never show any', async (t) => {
  const { acknowledged, steps } = await launch(t, { version: '4.2.0', seen: '4.1.0', prepare: async () => undefined });
  assert.deepEqual(acknowledged, ['4.2.0']);
  assert.equal(seenVersion(), '4.2.0');
  assert.deepEqual(steps, ['taken', 'no-section']);
});

test('a failed preparation is not acknowledged, so the next launch retries', async (t) => {
  const { acknowledged, steps, banner } = await launch(t, {
    version: '4.3.0',
    seen: '4.2.0',
    prepare: async () => {
      throw new Error('chunk failed');
    },
  });
  assert.equal(banner(), null);
  assert.deepEqual(acknowledged, []);
  assert.equal(seenVersion(), '4.2.0');
  assert.deepEqual(steps, ['taken', 'failed']);
});

test('an already closed version only acknowledges main’s lagging record', async (t) => {
  const current = await launch(t, { version: '4.4.0', seen: '4.4.0' });
  assert.deepEqual(current.acknowledged, ['4.4.0']);
  assert.equal(current.loads(), 0);
  assert.deepEqual(current.steps, ['current']);
  // 4.1.0 was closed earlier this session; a remount with a stale mark does not repeat it.
  const closed = await launch(t, { version: '4.1.0', seen: '4.0.0' });
  assert.deepEqual(closed.acknowledged, ['4.1.0']);
  assert.deepEqual(closed.steps, ['already-shown']);
});

test('a new install shows none, on the PC and on a phone', async (t) => {
  for (const boot of [{}, null]) {
    const { banner, loads, steps } = await launch(t, { version: '6.0.0', boot });
    assert.equal(banner(), null);
    assert.equal(loads(), 0);
    assert.deepEqual(steps, ['fresh-install']);
    assert.equal(seenVersion(), '6.0.0');
  }
});

test('a phone shows it after its page moved to a newer version, also where no mark was kept yet', async (t) => {
  const marked = await launch(t, { version: '6.1.0', seen: '6.0.0', boot: null });
  assert.equal(marked.banner()?.textContent, 'v6.1.0');
  await marked.close();
  assert.equal(seenVersion(), '6.1.0');
  assert.deepEqual(marked.acknowledged, [], 'there is no record of main’s to retire');
  const unmarked = await launch(t, { version: '6.2.0', boot: null, ranBefore: true });
  assert.equal(unmarked.banner()?.textContent, 'v6.2.0');
});

test('a downgrade neither shows nor acknowledges anything', async (t) => {
  const { acknowledged, steps, loads } = await launch(t, { version: '4.0.5', seen: '4.5.0', boot: {} });
  assert.deepEqual(acknowledged, []);
  assert.equal(loads(), 0);
  assert.deepEqual(steps, ['downgrade']);
  assert.equal(seenVersion(), '4.5.0');
});

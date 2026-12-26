import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { fakeCoreConfig } from '../test-support/fake-core-config.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, { expose: ['navigator', 'Element', 'HTMLElement', 'Node'] });
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
const { createRoot } = await import('react-dom/client');
const { setStarterGuideBlocking } = await import('../starter-guide-gate.ts');
const { _resetStartupReadsForTest, holdStartupReads, releaseStartupReads } = await import('../startup-reads.ts');
const { remoteConnectionInterruptedError } = await import('../remote-connection-state.ts');
const { useReleaseBanner } = await import('./use-release-banner.ts');
const { SEEN_VERSION_KEY } = await import('./whats-new.ts');

test.after(() => window.close());

const release = (version) => ({ version: `v${version}`, date: '2026-10-12', body: '- notes', items: [] });
const ReleaseBanner = ({ release: shown, onClose }) =>
  React.createElement('button', { type: 'button', className: 'banner', onClick: onClose }, shown.version);

function Probe({ version, load, ranBefore, onWaiting }) {
  const { shown, waiting, retire } = useReleaseBanner(version, load, ranBefore);
  onWaiting(waiting);
  return shown ? React.createElement(shown.ReleaseBanner, { release: shown.release, onClose: retire }) : null;
}

const settle = () =>
  act(async () => {
    for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });

/** One launch of `version` with the given stored mark; `boot: null` is a phone, which has no main process. `core` pushes
 *  what every client of it knows (fakeCoreConfig); without one it is a host that pushes nothing. */
async function launch(
  t,
  { version, seen, boot = { afterUpdate: true }, ranBefore = false, prepare, core, note, connection }
) {
  if (seen === undefined) window.localStorage.removeItem(SEEN_VERSION_KEY);
  else if (seen !== null) window.localStorage.setItem(SEEN_VERSION_KEY, seen);
  const acknowledged = [];
  const noted = [];
  const steps = [];
  let loads = 0;
  let waiting;
  window.mixdogDesktop = {
    ...(boot ? { bootContext: { bootId: 'b', processStartedAt: 1, ...boot } } : {}),
    ...(core ? { sections: core.sections } : {}),
    connection,
    acknowledgeWhatsNew: (acked) => acknowledged.push(acked),
    noteShownOnce: async (...fact) => {
      noted.push(fact);
      await note?.();
    },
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
  const onWaiting = (now) => {
    waiting = now;
  };
  await act(async () => root.render(React.createElement(Probe, { version, load, ranBefore, onWaiting })));
  await settle();
  const banner = () => container.querySelector('.banner');
  const close = () => act(async () => banner().click());
  return { acknowledged, noted, steps, banner, close, end, loads: () => loads, waiting: () => waiting };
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

test('what another client of the core has closed does not come up here, and goes when it is closed there', async (t) => {
  const closed = await launch(t, {
    version: '6.3.0',
    seen: '6.2.0',
    core: fakeCoreConfig({ releaseSeen: '6.3.0' }),
  });
  assert.deepEqual([closed.banner(), closed.loads(), closed.steps], [null, 0, ['seen-elsewhere']]);
  assert.deepEqual([seenVersion(), closed.acknowledged], ['6.3.0', ['6.3.0']], 'the next launch does not ask again');

  const core = fakeCoreConfig({ releaseSeen: '6.3.0' });
  const open = await launch(t, { version: '6.4.0', seen: null, boot: null, core });
  assert.equal(open.banner()?.textContent, 'v6.4.0');
  await act(async () => core.tell({ releaseSeen: '6.10.0' }));
  assert.equal(open.banner(), null);
  assert.deepEqual([seenVersion(), open.noted], ['6.4.0', []], 'it is not told again');
});

/** What a client of the core rejects a call with whose connection ended: on the PC, and on a phone. */
const LAPSES = {
  '6.5.0': () => Object.assign(new Error('gone'), { detail: { kind: 'connectionLost' } }),
  '6.5.1': remoteConnectionInterruptedError,
};

test('closing it tells the others; what could not be told is told at the next connection', async (t) => {
  for (const [version, lapse] of Object.entries(LAPSES)) {
    let down = true;
    const core = fakeCoreConfig({});
    const note = () => (down ? Promise.reject(lapse()) : undefined);
    const { close, banner, noted } = await launch(t, { version, seen: '6.4.0', core, note });
    await close();
    assert.deepEqual([banner(), seenVersion(), noted], [null, version, [['releaseSeen', version]]]);
    down = false;
    for (let i = 0; i < 2; i += 1) {
      core.lose();
      core.connect();
      await settle();
    }
    assert.deepEqual(noted, [
      ['releaseSeen', version],
      ['releaseSeen', version],
    ]);
  }
});

test('a core that refuses it, an older one, is not told again', async (t) => {
  const core = fakeCoreConfig({});
  const note = () => Promise.reject(Object.assign(new Error('unknown path'), { code: 'invalidParams' }));
  const { close, noted } = await launch(t, { version: '6.5.2', seen: '6.4.0', core, note });
  await close();
  core.lose();
  core.connect();
  await settle();
  assert.deepEqual([seenVersion(), noted], ['6.5.2', [['releaseSeen', '6.5.2']]]);
});

test('until the core is reached nothing comes up, since it may have been closed elsewhere', async (t) => {
  const core = fakeCoreConfig(null);
  const { banner, loads, waiting } = await launch(t, { version: '6.5.5', seen: '6.5.0', boot: null, core });
  assert.deepEqual([banner(), loads(), waiting()], [null, 0, true]);
  await act(async () => core.connect());
  await settle();
  assert.equal(banner()?.textContent, 'v6.5.5');
});

test('the window of a server leaves the news to this PC’s own', async (t) => {
  const { banner, loads, waiting, acknowledged } = await launch(t, {
    version: '6.5.6',
    seen: '6.5.5',
    connection: { kind: 'ssh' },
  });
  assert.deepEqual([banner(), loads(), waiting(), acknowledged, seenVersion()], [null, 0, false, [], '6.5.5']);
});

test('it tells that news are still to come until they are there or closed, also after a failure', async (t) => {
  setStarterGuideBlocking(true);
  t.after(() => setStarterGuideBlocking(false));
  const held = await launch(t, { version: '6.6.0', seen: '6.5.0' });
  assert.equal(held.waiting(), true);
  await act(async () => setStarterGuideBlocking(false));
  await settle();
  assert.deepEqual([held.waiting(), Boolean(held.banner())], [false, true]);
  const none = await launch(t, { version: '6.6.0', seen: '6.6.0' });
  assert.equal(none.waiting(), false);
  const core = fakeCoreConfig({});
  let down = true;
  const failed = await launch(t, {
    version: '6.7.0',
    seen: '6.6.0',
    core,
    prepare: () => (down ? Promise.reject(new Error('gone')) : Promise.resolve(release('6.7.0'))),
  });
  assert.deepEqual([failed.waiting(), failed.banner()], [true, null]);
  down = false;
  await act(async () => core.lose());
  await act(async () => core.connect());
  await settle();
  assert.deepEqual([failed.waiting(), failed.banner()?.textContent], [false, 'v6.7.0'], 'at the next connection');
});

test('a downgrade neither shows nor acknowledges anything', async (t) => {
  const { acknowledged, steps, loads } = await launch(t, { version: '4.0.5', seen: '4.5.0', boot: {} });
  assert.deepEqual(acknowledged, []);
  assert.equal(loads(), 0);
  assert.deepEqual(steps, ['downgrade']);
  assert.equal(seenVersion(), '4.5.0');
});

// The off-screen check of an open never holds the open up, and what was opened is shown when the turn ends whatever
// became of the check or of the command that asked for it.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';

const SESSION = 's1';
const PAGE = { targets: ['site/a.html'] };
const DRAWING = { content: { kind: 'svg', source: '<svg/>', title: 'Flow' } };

/** A service whose off-screen renders never answer, but the first `answered` inspections; `asked` resolves with a hanging
 *  render's abort signal once it is asked for. */
function setup(overrides = {}, answered = 0) {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-open-check-')));
  mkdirSync(join(cwd, 'site'));
  writeFileSync(join(cwd, 'site', 'a.html'), '<h1>a</h1>');
  const events = [];
  let reached;
  let asked = new Promise((resolve) => (reached = resolve));
  const stuck = (signal) => {
    reached({ signal });
    return new Promise(() => {});
  };
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}`,
    publish: (event) => events.push(event),
    watch: () => () => {},
    annotate: async () => [],
    inspectOffscreen: (_pane, _network, { signal }) =>
      answered-- > 0 ? Promise.resolve({ result: null, problems: [] }) : stuck(signal),
    annotateOffscreen: (_pane, _network, { signal }) => stuck(signal),
    // As the render itself does, whose limit is its own.
    actOffscreen: (_pane, _network, { signal }) =>
      Promise.race([
        stuck(signal),
        new Promise((_resolve, reject) => {
          signal.addEventListener('abort', () => reject(new Error('the export was cancelled')));
        }),
      ]),
    exportBytes: (_session, _tab, _format, _pane, _files, _onCut, signal) => stuck(signal),
    capture: async () => Buffer.from('SCREEN'),
    delay: async () => {},
    ...overrides,
  });
  return {
    service,
    events,
    run: (action, input) => service.execute({ sessionId: SESSION, cwd, action, input, callId: 'call-1' }),
    asked: async () => {
      const render = await asked;
      asked = new Promise((resolve) => (reached = resolve));
      return render;
    },
    reveals: () => events.filter((event) => event.reveal).map((event) => event.tab),
    active: () => service.snapshot().find((state) => state.sessionId === SESSION)?.active,
    cleanup() {
      service.dispose();
      rmSync(cwd, { recursive: true, force: true });
    },
  };
}

for (const [kind, input, opened] of [
  ['a page', PAGE, /^Prepared site\/a\.html \(html\) as tab v1\b/],
  ['inline content', DRAWING, /^Prepared inline svg "Flow" as tab v1\b/],
  ['a verify page', { ...PAGE, verify: true }, /^Opened site\/a\.html \(html\) for checking only \(tab v1\)/],
]) {
  test(`an open whose check hangs answers within 10 s that the tab is open and the check unfinished: ${kind}`, async (t) => {
    const s = setup();
    try {
      await s.service.setTurnActive(SESSION, true);
      t.mock.timers.enable({ apis: ['setTimeout'] });
      const opening = s.run('open', input);
      const { signal } = await s.asked();
      t.mock.timers.tick(10_000);
      const { text } = await opening;
      assert.match(text, opened);
      assert.match(text, /The tab is open, but its off-screen load check had not finished after 10 s/);
      assert.equal(signal.aborted, true, 'the check is stopped, its window and connections with it');
      await s.service.setTurnActive(SESSION, false);
      assert.deepEqual(s.reveals(), input.verify ? [] : ['v1']);
    } finally {
      t.mock.timers.reset();
      s.cleanup();
    }
  });
}

test('a reading the agent asked for says what did not finish, before the core gives the command up', async (t) => {
  const s = setup({ inspectOffscreen: async () => ({ result: null, problems: [] }) });
  const stuck = setup();
  try {
    await s.service.setTurnActive(SESSION, true);
    await s.run('open', PAGE);
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const drawn = async (action, input, what) => {
      const reading = assert.rejects(
        s.run(action, { tab: 'v1', ...input }),
        new RegExp(`^Error: ${what} did not finish within 25 s`)
      );
      const { signal } = await s.asked();
      t.mock.timers.tick(25_000);
      await reading;
      assert.equal(signal.aborted, true, action);
    };
    await drawn('capture', {}, 'drawing tab v1 off screen');
    await drawn('annotate', { add: [{ selector: 'h1' }] }, 'checking the marks of tab v1 off screen');

    await stuck.service.setTurnActive(SESSION, true);
    const opening = stuck.run('open', PAGE);
    await stuck.asked();
    t.mock.timers.tick(10_000);
    await opening;
    for (const [action, what] of [
      ['check', 'the off-screen check of tab v1'],
      ['inspect', 'the off-screen inspection of tab v1'],
    ]) {
      const reading = assert.rejects(
        stuck.run(action, { tab: 'v1' }),
        new RegExp(`^Error: ${what} did not finish within 25 s`)
      );
      const { signal } = await stuck.asked();
      t.mock.timers.tick(25_000);
      await reading;
      assert.equal(signal.aborted, true, action);
    }
  } finally {
    t.mock.timers.reset();
    s.cleanup();
    stuck.cleanup();
  }
});

test('the turn end shows a tab whose check failed, and one whose command is still waiting on its check', async () => {
  const failed = setup({ inspectOffscreen: () => Promise.reject(new Error('no window')) });
  const waiting = setup();
  try {
    await failed.service.setTurnActive(SESSION, true);
    assert.match((await failed.run('open', PAGE)).text, /as tab v1\b[\s\S]*off-screen load check failed: no window/);
    await failed.service.setTurnActive(SESSION, false);
    assert.deepEqual([failed.reveals(), failed.active()], [['v1'], 'v1']);

    await waiting.service.setTurnActive(SESSION, true);
    waiting.run('open', PAGE).catch(() => {});
    await waiting.asked();
    await waiting.service.setTurnActive(SESSION, false);
    assert.deepEqual([waiting.reveals(), waiting.active()], [['v1'], 'v1']);
  } finally {
    failed.cleanup();
    waiting.cleanup();
  }
});

for (const [kind, input, prepare] of [
  ['a page', PAGE, 'preparePane'],
  ['inline content', { content: { kind: 'html', source: '<p>x</p>', title: 'Flow' } }, 'prepareInlinePage'],
]) {
  test(`a tab still being prepared when its turn ends is shown once it is ready: ${kind}`, async () => {
    let ready;
    let preparing;
    const started = new Promise((resolve) => (preparing = resolve));
    const late = setup({
      inspectOffscreen: async () => ({ result: null, problems: [] }),
      [prepare]: () => {
        preparing();
        return new Promise((resolve) => (ready = () => resolve(`http://127.0.0.1:1/${'u'.repeat(32)}/late.html`)));
      },
    });
    try {
      await late.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Shown' } });
      assert.equal(late.active(), 'v1');
      await late.service.setTurnActive(SESSION, true);
      const opening = late.run('open', input);
      await started;
      await late.service.setTurnActive(SESSION, false);
      ready();
      const { text } = await opening;
      assert.deepEqual([late.reveals().at(-1), late.active()], ['v2', 'v2']);
      assert.doesNotMatch(text, /when this turn ends/);
    } finally {
      late.cleanup();
    }
  });
}

const endings = {
  'the tab is closed': (s) => s.run('close', { tab: 'v1' }),
  'the session is deleted': (s) => s.service.releaseSession(SESSION),
  'the app quits': (s) => s.service.dispose(),
};
for (const [action, input] of [
  ['open', PAGE],
  ['check', { tab: 'v1' }],
  ['annotate', { tab: 'v1', add: [{ selector: 'h1' }] }],
  ['capture', { tab: 'v1' }],
  ['act', { tab: 'v1', steps: [{ do: 'click', selector: 'h1' }] }],
]) {
  test(`${action} stops with the tab it reads, not at its time limit`, async () => {
    for (const [when, end] of Object.entries(endings)) {
      // The open's own check answers; the reading after it hangs.
      const s = setup({}, action === 'open' ? 0 : 1);
      try {
        await s.service.setTurnActive(SESSION, true);
        if (action !== 'open') await s.run('open', PAGE);
        const stopped = assert.rejects(s.run(action, input), /^Error: visualize tab "v1" was closed$/, when);
        const { signal } = await s.asked();
        await end(s);
        assert.equal(signal?.aborted, true, when);
        const { length } = s.events;
        await stopped;
        assert.equal(s.events.length, length, `${when}: nothing is published for the tab afterwards`);
      } finally {
        s.cleanup();
      }
    }
  });
}

test('the check of a verify tab ends with the turn that closes the tab', async () => {
  const s = setup();
  try {
    await s.service.setTurnActive(SESSION, true);
    const opening = assert.rejects(s.run('open', { ...PAGE, verify: true }), /^Error: visualize tab "v1" was closed$/);
    const { signal } = await s.asked();
    await s.service.setTurnActive(SESSION, false);
    assert.equal(signal.aborted, true);
    await opening;
  } finally {
    s.cleanup();
  }
});
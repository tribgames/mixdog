import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeService } from './service.ts';

const SESSION = 's1';

function setup(overrides = {}) {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-turn-verify-')));
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'a.html'), '<h1>a</h1>');
  writeFileSync(join(cwd, 'site', 'b.html'), '<h1>b</h1>');
  const events = [];
  const calls = { capture: 0, inspect: 0 };
  let prepared = 0;
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    async preparePane(target) {
      prepared += 1;
      return `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}?${prepared}`;
    },
    publish: (event) => events.push(event),
    publishHost: () => {},
    watch: () => () => {},
    annotate: async () => [],
    async inspectOffscreen() {
      return {
        result: { elements: [], findings: [], outline: [], viewport: {}, page: {} },
        problems: ['error: boom (line 3)'],
      };
    },
    async capture() {
      calls.capture += 1;
      return Buffer.from('SCREEN');
    },
    async inspect() {
      calls.inspect += 1;
      return [];
    },
    async exportBytes() {
      return Buffer.from('OFFSCREEN');
    },
    async onScreen() {
      return 'visible';
    },
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  });
  const run = (action, input, callId) =>
    service.execute({ sessionId: SESSION, cwd, action, input, ...(callId ? { callId } : {}) });
  const state = () => service.snapshot().find((entry) => entry.sessionId === SESSION);
  // The tabs a client is given: a verify-only tab is never among them.
  const tabIds = () => (state()?.tabs ?? []).map((tab) => tab.id);
  // Whether the session still holds the tab at all (shown or not).
  const alive = (id) => service.tabView(SESSION, id) !== null;
  const reveals = () => events.filter((event) => event.reveal);
  return {
    cwd,
    events,
    calls,
    service,
    run,
    state,
    tabIds,
    alive,
    reveals,
    async cleanup() {
      service.dispose();
      await service.settled();
      rmSync(cwd, { recursive: true, force: true });
    },
  };
}

const endings = {
  done: (t) => t.service.setTurnActive(SESSION, false),
  stopped: (t) => t.service.observeTurns([{ id: SESSION, working: false }]),
  'left the roster': (t) => t.service.observeTurns([]),
};

for (const [kind, end] of Object.entries(endings)) {
  test(`a verify open in a turn is not revealed and is closed when the turn ends (${kind})`, async () => {
    const t = setup();
    try {
      await t.service.setTurnActive(SESSION, true);
      const shown = await t.run('open', { targets: ['site/b.html'] }, 'call-shown');
      assert.match(shown.text, /as tab v1\b/);
      const file = await t.run('open', { targets: ['site/a.html'], verify: true }, 'call-file');
      const inline = await t.run(
        'open',
        { content: { kind: 'svg', source: '<svg/>', title: 'Flow' }, verify: true },
        'call-inline'
      );
      for (const result of [file, inline]) {
        assert.doesNotMatch(result.text, /as tab /, 'no chat card reads this result');
        assert.equal(result.tabs, undefined, 'no tab line for a chat card either');
        assert.match(result.text, /\(tab v\d\); the user is not shown it, it closes when the turn ends\./);
      }
      assert.deepEqual(t.tabIds(), [], 'a client is given nothing of the turn while it runs');
      assert.ok(t.alive('v1') && t.alive('v2') && t.alive('v3'));
      assert.equal(t.reveals().length, 0);
      assert.ok(t.events.every((event) => event.held === true));

      await end(t);
      assert.ok(!t.alive('v2') && !t.alive('v3'), 'the check tabs are closed');
      assert.deepEqual(t.tabIds(), ['v1'], 'only the deliverable stays');
      assert.equal(t.state().active, 'v1');
      const reveal = t.reveals();
      assert.equal(reveal.length, 1);
      assert.equal(reveal[0].tab, 'v1', 'the turn end reveals the deliverable, never a check tab');
      assert.deepEqual(t.state().goneOpens ?? [], [], 'a verify open names no call');
      assert.ok(!t.state().history?.some((item) => item.label === 'Flow' || item.label === 'a.html'));
    } finally {
      await t.cleanup();
    }
  });
}

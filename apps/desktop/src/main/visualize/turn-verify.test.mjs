import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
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
    cleanup() {
      service.dispose();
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
      t.cleanup();
    }
  });
}

test('a failing turn-end step still closes the verify tabs', async () => {
  const { createTurnHolds } = await import('./turn-hold.ts');
  const sessions = new Map([[SESSION, { tabs: [{ id: 'v1', targets: [] }], active: null }]]);
  const closed = [];
  const holds = new Map();
  const turns = createTurnHolds({
    holds,
    sessions,
    publish: () => {},
    views: {
      stateOf: (sessionId) => ({ sessionId, tabs: [], active: null }),
      hostStateOf: (sessionId) => ({ sessionId, tabs: [], active: null }),
    },
    tabs: { closeVerify: (sessionId) => closed.push(sessionId) },
    reloads: { reload: async () => {} },
    thumbnails: {
      async takeAtTurnEnd() {
        throw new Error('thumbnail failed');
      },
    },
    versions: null,
  });
  const warn = console.warn;
  console.warn = () => {};
  try {
    await turns.setTurnActive(SESSION, true);
    holds.get(SESSION).reveal.push('v1');
    await turns.setTurnActive(SESSION, false);
  } finally {
    console.warn = warn;
  }
  assert.deepEqual(closed, [SESSION]);
  assert.equal(holds.has(SESSION), false);
});

test('a turn with only verify opens reveals nothing at its end', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.ok(t.alive('v1'));
    await t.service.setTurnActive(SESSION, false);
    assert.ok(!t.alive('v1'));
    assert.equal(t.reveals().length, 0);
    assert.equal(t.state(), undefined, 'no tab is left in the session');
  } finally {
    t.cleanup();
  }
});

test('a verify open asked for while the earlier turn end is applied is the running turn’s: it opens after that end and closes at its own', async () => {
  let release;
  let started;
  let first = true;
  const taking = new Promise((resolve) => {
    started = resolve;
  });
  const t = setup({
    thumbnailOffscreen: () => {
      // Only the first turn end waits; the successor's end answers at once.
      if (!first) return Promise.resolve(null);
      first = false;
      return new Promise((resolve) => {
        started();
        release = () => resolve(null);
      });
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/b.html'] });
    await t.run('open', { targets: ['site/a.html'], verify: true });
    const ending = t.service.setTurnActive(SESSION, false);
    await taking;
    // The next turn starts during that flush and keeps running; what it asks for waits for that end.
    await t.service.setTurnActive(SESSION, true);
    const opening = t.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Flow' }, verify: true });
    await new Promise((resolve) => setImmediate(resolve));
    assert.ok(!t.alive('v3'), 'not opened into the ending turn');
    release();
    await ending;
    await opening;
    assert.ok(!t.alive('v2'), 'the first turn’s own check tab is closed');
    assert.ok(t.alive('v3'), 'the running turn can still check its tab');
    assert.match((await t.run('capture', { tab: 'v3', output: 'shot.png' })).text, /drawn off screen/);
    await t.service.setTurnActive(SESSION, false);
    assert.ok(!t.alive('v3'), 'its own turn end closes it');
  } finally {
    t.cleanup();
  }
});

test('verify tabs never count toward the tab limit, so they never evict a shown tab', async () => {
  const t = setup();
  try {
    const inline = (title, verify) => ({
      content: { kind: 'svg', source: '<svg/>', title },
      ...(verify ? { verify } : {}),
    });
    await t.run('open', inline('shown'));
    for (let i = 0; i < 12; i += 1) await t.run('open', inline(`check ${i}`, true));
    assert.deepEqual(t.tabIds(), ['v1'], 'the shown tab is still there');
    for (let id = 2; id <= 13; id += 1) assert.ok(t.alive(`v${id}`), `check tab v${id} is not evicted either`);
  } finally {
    t.cleanup();
  }
});

test('promoting a verify tab by a plain open enforces the tab limit then', async () => {
  const t = setup();
  try {
    const inline = (title, verify) => ({
      content: { kind: 'svg', source: '<svg/>', title },
      ...(verify ? { verify } : {}),
    });
    for (let i = 0; i < 8; i += 1) await t.run('open', inline(`shown ${i}`));
    await t.run('open', inline('check', true));
    await t.run('open', inline('check 2', true));
    assert.equal(t.tabIds().length, 8);
    assert.ok(t.alive('v1'), 'verify opens evicted nothing');
    await t.run('open', inline('check'));
    assert.ok(!t.alive('v1'), 'the oldest shown tab went when the check tab became shown');
    assert.ok(t.alive('v9') && t.alive('v10'));
    assert.deepEqual(t.tabIds(), ['v2', 'v3', 'v4', 'v5', 'v6', 'v7', 'v8', 'v9']);
  } finally {
    t.cleanup();
  }
});

test('a verify open with no turn hold is never shown, active, carded or kept in history', async () => {
  const t = setup();
  try {
    const result = await t.run('open', { targets: ['site/a.html'], verify: true }, 'call-v');
    assert.doesNotMatch(result.text, /as tab |Showing /);
    assert.equal(result.tabs, undefined);
    assert.ok(t.alive('v1'));
    assert.equal(t.reveals().length, 0);
    assert.ok(t.events.length > 0 && t.events.every((event) => !event.held));
    assert.ok(t.events.every((event) => event.state.tabs.length === 0 && event.state.active === null));
    assert.deepEqual(t.service.snapshot(), [], 'a renderer that loads is given nothing');
    assert.deepEqual(t.service.hostSnapshot(), [], 'neither is a paired device');

    await t.run('close', { tab: 'v1' });
    assert.ok(!t.alive('v1'));
    assert.deepEqual(t.service.snapshot(), [], 'a manual close leaves no history entry');
    assert.deepEqual(t.service.hostSnapshot(), []);
  } finally {
    t.cleanup();
  }
});

test('with no turn hold, check, inspect, capture and export of a verify tab stay off screen', async () => {
  const t = setup({
    async renderExport() {
      return { data: Buffer.from('PAGE'), problems: [] };
    },
  });
  try {
    await t.run('open', { targets: ['site/a.html'], verify: true });
    await t.run('open', { content: { kind: 'mermaid', source: 'graph TD; A-->B', title: 'Flow' }, verify: true });
    assert.match((await t.run('check', { tab: 'v1' })).text, /Checked tab v1 \(checked off screen\)/);
    assert.match((await t.run('inspect', { tab: 'v1' })).text, /laid out off screen at 1280×900:/);
    const captured = await t.run('capture', { tab: 'v2', output: 'shot.png' });
    assert.match(captured.text, /drawn off screen\./);
    assert.equal(readFileSync(join(t.cwd, 'shot.png'), 'utf8'), 'OFFSCREEN');
    assert.match((await t.run('export', { tab: 'v2', format: 'png', output: 'out.png' })).text, /drawn off screen/);
    await assert.rejects(t.run('annotate', { tab: 'v1', clear: true }), /never shown/);
    assert.deepEqual([t.calls.capture, t.calls.inspect], [0, 0], 'the panel was never used');
    assert.equal(t.events.filter((event) => event.reveal).length, 0);
    assert.deepEqual(t.service.snapshot(), [], 'nothing was activated');
  } finally {
    t.cleanup();
  }
});

test('a verify tab from a hold-less open closes at the next turn end', async () => {
  const t = setup();
  try {
    await t.run('open', { targets: ['site/a.html'], verify: true });
    await t.service.setTurnActive(SESSION, true);
    assert.ok(t.alive('v1'), 'a turn starting does not close it');
    await t.service.setTurnActive(SESSION, false);
    assert.ok(!t.alive('v1'));
    assert.equal(t.reveals().length, 0);
  } finally {
    t.cleanup();
  }
});

test('a verify tab from a hold-less open closes when its session leaves the roster', async () => {
  const t = setup();
  try {
    await t.run('open', { targets: ['site/a.html'], verify: true });
    await t.service.observeTurns([{ id: 'other', working: false }]);
    assert.ok(!t.alive('v1'));
  } finally {
    t.cleanup();
  }
});

test('a plain open of a hold-less verify tab makes it a shown tab that stays', async () => {
  const t = setup();
  try {
    await t.run('open', { targets: ['site/a.html'], verify: true });
    await t.run('open', { targets: ['site/a.html'] });
    assert.deepEqual(t.tabIds(), ['v1']);
    assert.equal(t.state().active, 'v1');
    assert.equal(t.reveals().length, 1);
    await t.service.setTurnActive(SESSION, true);
    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(t.tabIds(), ['v1']);
  } finally {
    t.cleanup();
  }
});

test('verify then a plain open of the same target: it is a shown tab and stays', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'], verify: true });
    const plain = await t.run('open', { targets: ['site/a.html'] }, 'call-plain');
    assert.match(plain.text, /as tab v1\b/);
    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(t.tabIds(), ['v1']);
    assert.equal(t.reveals().at(-1).tab, 'v1');
    assert.equal(t.state().active, 'v1');
  } finally {
    t.cleanup();
  }
});

test('a verify open after a plain open of the same target leaves it shown', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'] });
    const again = await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.match(again.text, /already open and stays as it is/);
    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(t.tabIds(), ['v1']);
    assert.equal(t.reveals().at(-1).tab, 'v1');
  } finally {
    t.cleanup();
  }
});

test('a verify open of a tab the user already has shown neither hides nor closes it', async () => {
  const t = setup();
  try {
    await t.run('open', { targets: ['site/a.html'] });
    assert.equal(t.state().active, 'v1');
    await t.service.setTurnActive(SESSION, true);
    t.events.length = 0;
    await t.run('open', { targets: ['site/a.html'], verify: true });
    await t.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Flow' } });
    await t.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Flow' }, verify: true });
    await t.service.setTurnActive(SESSION, false);
    assert.deepEqual(t.tabIds(), ['v1', 'v2']);
    assert.equal(t.reveals().length, 1, 'only the plain open of the new tab is revealed');
    assert.equal(t.reveals()[0].tab, 'v2');
  } finally {
    t.cleanup();
  }
});

test('check, inspect and capture still work on a verify tab, off screen', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    const opened = await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.match(opened.text, /Page problems while it loaded off screen:\n- error: boom \(line 3\)/);
    assert.match(opened.text, /check, inspect, act, capture and export work on the tab now, off screen/);
    await t.run('open', { content: { kind: 'mermaid', source: 'graph TD; A-->B', title: 'Flow' }, verify: true });

    assert.match((await t.run('check', { tab: 'v1' })).text, /Checked tab v1 \(checked off screen/);
    assert.match((await t.run('inspect', { tab: 'v1' })).text, /Inspection of tab v1, laid out off screen/);
    const captured = await t.run('capture', { tab: 'v2', output: 'shot.png' });
    assert.match(captured.text, /drawn off screen/);
    assert.equal(readFileSync(join(t.cwd, 'shot.png'), 'utf8'), 'OFFSCREEN');
    assert.equal(t.events.filter((event) => !event.held).length, 0, 'nothing reached the panel');
  } finally {
    t.cleanup();
  }
});

test('a file change of a verify tab does not keep a version or reload it at the turn end', async () => {
  const watched = new Map();
  const t = setup({
    watch(path, onChange) {
      watched.set(path, onChange);
      return () => watched.delete(path);
    },
  });
  try {
    await t.service.setTurnActive(SESSION, true);
    await t.run('open', { targets: ['site/a.html'], verify: true });
    writeFileSync(join(t.cwd, 'site', 'a.html'), '<h1>edit</h1>');
    watched.get(join(t.cwd, 'site', 'a.html'))();
    await t.service.settled();
    await t.service.setTurnActive(SESSION, false);
    assert.ok(!t.alive('v1'));
    assert.equal(t.reveals().length, 0);
  } finally {
    t.cleanup();
  }
});

test('a verify open outside a turn reveals nothing', async () => {
  const t = setup();
  try {
    await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.equal(t.reveals().length, 0);
    assert.ok(t.events.every((event) => !event.reveal && !event.held));
  } finally {
    t.cleanup();
  }
});

test("a sub-agent's verify open never says it is shown in its owner's panel", async () => {
  const t = setup({ ownerSessionId: () => 'sess_lead' });
  try {
    for (const name of ['c.png', 'd.pdf', 'e.docx']) writeFileSync(join(t.cwd, 'site', name), name);
    const inputs = [
      { targets: ['site/a.html'] },
      { targets: ['site/a.html', 'site/c.png'] },
      { targets: ['site/c.png', 'site/d.pdf', 'site/e.docx'] },
      { content: { kind: 'svg', source: '<svg/>', title: 'Flow' } },
    ];
    for (const input of inputs) {
      const checked = await t.run('open', { ...input, verify: true });
      assert.match(checked.text, /the user is not shown it/);
      assert.doesNotMatch(checked.text, /side panel/);
    }
    const plain = await t.run('open', inputs[1]);
    assert.match(
      plain.text,
      /\nShown in the side panel of session sess_lead \(the conversation this agent works for\)\.$/
    );
  } finally {
    t.cleanup();
  }
});

for (const [when, inTurn] of [
  ['during a turn', true],
  ['outside a turn', false],
]) {
  test(`a sub-agent's later actions on a verify tab never say it is shown either (${when})`, async () => {
    const t = setup({
      ownerSessionId: () => SESSION,
      actOffscreen: async () => ({ outcomes: [{ step: 1, label: 'click h1', ok: true, detail: '' }], problems: [] }),
      renderExport: async () => ({ data: Buffer.from('PAGE'), problems: [] }),
    });
    const asAgent = (action, input) => t.service.execute({ sessionId: 'sess_agent', cwd: t.cwd, action, input });
    const actions = (tab) => [
      ['check', { tab }],
      ['capture', { tab, output: `${tab}.png` }],
      ['inspect', { tab }],
      ['act', { tab, steps: [{ do: 'click', selector: 'h1' }] }],
      ['export', { tab, format: 'png', output: `${tab}-out.png` }],
      ['close', { tab }],
    ];
    const note = /\nShown in the side panel of session s1 \(the conversation this agent works for\)\.$/;
    try {
      if (inTurn) await t.service.setTurnActive(SESSION, true);
      await asAgent('open', { targets: ['site/a.html'], verify: true });
      await asAgent('open', { targets: ['site/b.html'] });
      for (const [action, input] of actions('v1')) {
        assert.doesNotMatch((await asAgent(action, input)).text, /side panel/, action);
      }
      for (const [action, input] of actions('v2')) {
        assert.match((await asAgent(action, input)).text, note, action);
      }
    } finally {
      t.cleanup();
    }
  });
}

test("a sub-agent's close of every tab names the owner's panel only when a shown tab was among them", async () => {
  const t = setup({ ownerSessionId: () => SESSION });
  const asAgent = (action, input) => t.service.execute({ sessionId: 'sess_agent', cwd: t.cwd, action, input });
  try {
    await asAgent('open', { targets: ['site/a.html'], verify: true });
    const hidden = await asAgent('close', {});
    assert.match(hidden.text, /^Closed 1 visualize tab\./);
    assert.doesNotMatch(hidden.text, /side panel/);

    await asAgent('open', { targets: ['site/a.html'], verify: true });
    await asAgent('open', { targets: ['site/b.html'] });
    const mixed = await asAgent('close', {});
    assert.match(mixed.text, /^Closed 2 visualize tabs\./);
    assert.match(mixed.text, /\nShown in the side panel of session s1 /);
  } finally {
    t.cleanup();
  }
});

test('verify must be a boolean, and does not apply to a web URL', async () => {
  const t = setup();
  try {
    await assert.rejects(t.run('open', { targets: ['site/a.html'], verify: 'yes' }), /verify must be a boolean/);
    await assert.rejects(t.run('open', { targets: ['http://localhost:3000'], verify: true }), /input\.verify applies/);
  } finally {
    t.cleanup();
  }
});

test('verify tabs stay hidden during user-wait release and close only when the turn ends', async () => {
  const t = setup();
  try {
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'], verify: true });
    assert.ok(t.alive('v2'));

    // Waiting on user input reveals v1 only; verify tab v2 stays hidden and alive for the rest of the turn.
    await t.service.observeTurnEdge({
      id: SESSION,
      leadWorking: true,
      awaitingApproval: true,
      awaitingQuestion: true,
    });
    assert.deepEqual(
      t.reveals().map((event) => [event.tab, event.state.tabs.map((tab) => tab.id)]),
      [['v1', ['v1']]]
    );
    assert.deepEqual(t.tabIds(), ['v1']);
    assert.deepEqual(
      t.service
        .hostSnapshot()
        .find((entry) => entry.sessionId === SESSION)
        .tabs.map((tab) => tab.id),
      ['v1']
    );
    assert.ok(t.alive('v2'), 'verify tab survives user-wait release until turn end');

    // Turn ends directly from waiting state -> verify tab closes.
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    assert.ok(!t.alive('v2'), 'verify tab closes when turn ends from wait');
  } finally {
    t.cleanup();
  }
});

test('a turn with only a verify tab reveals nothing on user wait and closes it when the turn ends', async () => {
  const t = setup();
  try {
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.deepEqual(t.tabIds(), []);
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true, awaitingApproval: true });
    assert.equal(t.reveals().length, 0);
    assert.equal(t.state(), undefined);
    assert.ok(t.alive('v1'), 'verify-only tab stays alive while waiting on user');

    // Resume, then end the turn -> verify tab closes.
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    assert.ok(t.alive('v1'));
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    assert.ok(!t.alive('v1'));
    assert.equal(t.reveals().length, 0);
  } finally {
    t.cleanup();
  }
});

test('idle roster pushes and row edges keep a background sub-agent verify tab alive until the next turn end', async () => {
  const t = setup();
  try {
    // Lead's turn finishes; a background sub-agent opens a verify tab in the Lead's session with no hold.
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    await t.run('open', { targets: ['site/a.html'], verify: true });
    assert.ok(t.alive('v1'));

    // Idle roster push (sub-agent still working) and idle row edge must leave v1 alive for capture/check/inspect.
    await t.service.observeTurns([{ id: SESSION, leadWorking: false, working: true, agentWorking: true }]);
    assert.ok(t.alive('v1'), 'idle roster push must not close a hold-less verify tab');
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    assert.ok(t.alive('v1'), 'idle row edge must not close a hold-less verify tab');
    const shot = await t.run('capture', { tab: 'v1' });
    assert.equal(shot.image.mimeType, 'image/png');

    // The next Lead turn end closes it.
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    assert.ok(t.alive('v1'));
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    assert.ok(!t.alive('v1'), 'next turn end closes the hold-less verify tab');
  } finally {
    t.cleanup();
  }
});

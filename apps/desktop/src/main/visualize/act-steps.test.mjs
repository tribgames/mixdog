// `visualize act`: request parsing, the step loop run against a real DOM, and
// the service routing (off-screen window, final capture).
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { JSDOM } from 'jsdom';

import { runActSteps } from './act-steps.ts';
import { createVisualizeService } from './service.ts';
import { parseVisualizeRequest } from './targets.ts';

const cwd = realpathSync(tmpdir());
const parseAct = (input) => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'act', input });

test('act requests with invalid input are rejected with the reason', () => {
  const rejects = [
    [{ tab: 'v1' }, /steps must list 1-25 steps/],
    [{ tab: 'v1', steps: Array.from({ length: 26 }, () => ({ do: 'wait', ms: 1 })) }, /steps must list 1-25/],
    [{ tab: 'v1', steps: [{ do: 'hover', selector: 'a' }] }, /steps\[0\]: do must be click, type/],
    [{ tab: 'v1', steps: [{ do: 'wait', ms: 1 }, { do: 'click' }] }, /steps\[1\]: selector must be a non-empty/],
    [{ tab: 'v1', steps: [{ do: 'type', selector: 'input' }] }, /steps\[0\]: type requires text/],
    [{ tab: 'v1', steps: [{ do: 'key', key: 'Hyper+a' }] }, /unknown modifier "Hyper"/],
    [{ tab: 'v1', steps: [{ do: 'key', key: 'two words' }] }, /neither one character nor a key name/],
    [{ tab: 'v1', steps: [{ do: 'scroll' }] }, /scroll takes a selector/],
    [{ tab: 'v1', steps: [{ do: 'wait' }] }, /wait takes ms/],
    [{ tab: 'v1', steps: [{ do: 'wait', ms: 10_001 }] }, /ms must be a whole number from 1 to 10000/],
    [{ tab: 'v1', steps: [{ do: 'wait', selector: 'a', timeout: 0 }] }, /timeout must be a whole number/],
    [{ tab: 'v1', steps: [{ do: 'evaluate', script: ' ' }] }, /script must be a non-empty string/],
    [{ tab: 'v1', output: 'end.jpg', steps: [{ do: 'wait', ms: 1 }] }, /output must be a \.png path/],
    [{ tab: 'v1', pane: 0, steps: [{ do: 'wait', ms: 1 }] }, /pane must be a whole number from 1 to 6/],
    [{ steps: [{ do: 'wait', ms: 1 }] }, /tab must be a non-empty string/],
  ];
  for (const [input, error] of rejects) assert.throws(() => parseAct(input), error, JSON.stringify(input));
});

/** A page in jsdom whose `exec` runs a script the way a frame does. */
function page(body) {
  const dom = new JSDOM(`<!doctype html><html><body>${body}</body></html>`, { runScripts: 'outside-only' });
  const { window } = dom;
  // Layout APIs jsdom lacks; Chromium has them.
  window.Element.prototype.scrollIntoView = () => {};
  window.Element.prototype.checkVisibility = function () {
    return !this.hidden;
  };
  window.HTMLFormElement.prototype.requestSubmit = function () {
    this.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  };
  return { window, document: window.document, exec: async (script) => window.eval(script) };
}

test('steps run in order against the page and evaluate values come back', async () => {
  // The steps wait on this clock: the page shows `.done` 30 ms after the click.
  let clock = 0;
  let doneAt = Number.POSITIVE_INFINITY;
  const sleep = async (ms) => {
    clock += ms;
    if (clock < doneAt) return;
    doneAt = Number.POSITIVE_INFINITY;
    document.body.insertAdjacentHTML('beforeend', '<p class="done">done</p>');
  };
  const { window, document, exec } = page(`
    <button id="go">Go</button><p id="count">0</p>
    <form id="f"><input id="name" value="old"></form>
    <div id="list" style="overflow:auto"></div>`);
  const seen = [];
  document.querySelector('#go').addEventListener('click', (event) => {
    seen.push(`click ${event.clientX >= 0}`);
    document.querySelector('#count').textContent = String(Number(document.querySelector('#count').textContent) + 1);
    doneAt = clock + 30;
  });
  document.querySelector('#name').addEventListener('input', (event) => seen.push(`input ${event.target.value}`));
  document.querySelector('#name').addEventListener('change', () => seen.push('change'));
  document.addEventListener('keydown', (event) => seen.push(`keydown ${event.key} ctrl=${event.ctrlKey}`));
  document.querySelector('#f').addEventListener('submit', (event) => {
    event.preventDefault();
    seen.push('submit');
  });
  const steps = parseAct({
    tab: 'v1',
    steps: [
      { do: 'click', selector: '#go' },
      { do: 'type', selector: '#name', text: 'Ada' },
      { do: 'key', key: 'Control+a' },
      { do: 'key', key: 'Enter', selector: '#name' },
      { do: 'wait', selector: '.done', timeout: 2000 },
      { do: 'scroll', selector: '#list' },
      {
        do: 'evaluate',
        script:
          '({ count: document.querySelector("#count").textContent, name: document.querySelector("#name").value })',
      },
      { do: 'evaluate', script: '(async () => { await new Promise((r) => setTimeout(r, 5)); return [1, "two"]; })()' },
    ],
  }).steps;
  const outcomes = await runActSteps(steps, exec, { now: () => clock, sleep });
  assert.ok(
    outcomes.every((outcome) => outcome.ok),
    JSON.stringify(outcomes)
  );
  assert.equal(outcomes.length, 8);
  assert.deepEqual(seen, [
    'click true',
    'input Ada',
    'change',
    'keydown a ctrl=true',
    'keydown Enter ctrl=false',
    'submit',
  ]);
  assert.equal(outcomes[0].detail, 'clicked button#go');
  assert.equal(outcomes[3].detail, 'pressed Enter on input#name (submitted its form)');
  assert.match(outcomes[4].detail, /^\.done is shown after \d+ ms$/);
  assert.equal(outcomes[6].value, '{"count":"1","name":"Ada"}');
  assert.equal(outcomes[7].value, '[1,"two"]');
  window.close();
});

test('a page call that never answers fails at the time limit', async () => {
  const steps = parseAct({ tab: 'v1', steps: [{ do: 'click', selector: 'a' }] }).steps;
  const [outcome] = await runActSteps(steps, () => new Promise(() => {}), { budgetMs: 50, now: () => 0 });
  assert.equal(outcome.ok, false);
  assert.match(outcome.error, /the step did not finish within \d+ ms/);
  const [gone] = await runActSteps(steps, async () => {
    throw new Error('the page is no longer shown');
  });
  assert.equal(gone.error, 'the page could not run it: the page is no longer shown');
});

function service(overrides = {}) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-act-')));
  mkdirSync(join(dir, 'site'));
  writeFileSync(join(dir, 'site', 'a.html'), '<button id="go">Go</button>');
  writeFileSync(join(dir, 'site', 'pic.png'), 'png');
  const calls = { offscreen: [], capture: 0, exportBytes: 0, inspectOffscreen: [] };
  const events = [];
  const outcomes = [{ step: 1, label: 'click #go', ok: true, detail: 'clicked button#go' }];
  const visualize = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}`,
    publish: (event) => events.push(event),
    watch: () => () => {},
    annotate: async () => [],
    async inspectOffscreen(pane, allowNetwork, options) {
      calls.inspectOffscreen.push({ pane: pane.label, allowNetwork, options });
      return {
        result: {
          viewport: options.viewport ?? { width: 1280, height: 900 },
          page: { width: 1280, height: 900 },
          elements: [],
          findings: [],
          findingCount: 0,
          outline: [],
        },
        problems: [],
      };
    },
    async actOffscreen(pane, allowNetwork, options) {
      calls.offscreen.push({ pane: pane.label, allowNetwork, ...options });
      return {
        outcomes: [
          ...outcomes,
          { step: 2, label: 'wait for .x', ok: false, error: 'no visible element matches ".x" after 5000 ms' },
        ],
        ...(options.capture ? { png: Buffer.from('HIDDEN') } : {}),
        problems: ['error: boom (line 3)'],
      };
    },
    async capture() {
      calls.capture += 1;
      return Buffer.from('SCREEN');
    },
    async exportBytes() {
      calls.exportBytes += 1;
      return Buffer.from('OFFSCREEN');
    },
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  });
  const run = (action, input) => visualize.execute({ sessionId: 's1', cwd: dir, action, input });
  const cleanup = async () => {
    visualize.dispose();
    await visualize.settled();
    rmSync(dir, { recursive: true, force: true });
  };
  return { dir, calls, events, visualize, run, cleanup };
}

test('act refuses tabs without an HTML page and outputs outside the project', async () => {
  const t = service();
  try {
    await t.run('open', { targets: ['site/pic.png'] });
    await t.run('open', { targets: ['site/a.html'] });
    const click = [{ do: 'click', selector: '#go' }];
    await assert.rejects(t.run('act', { tab: 'v1', steps: click }), /act works on HTML pages only; tab v1/);
    await assert.rejects(t.run('act', { tab: 'v2', pane: 2, steps: click }), /tab v2 has 1 pane, no pane 2/);
    await assert.rejects(
      t.run('act', { tab: 'v2', output: '../outside.png', steps: click }),
      /output is outside the working directory/
    );
    assert.equal(t.calls.offscreen.length, 0);
  } finally {
    await t.cleanup();
  }
});

test("a sub-agent's act and inspect while the lead is idle leave the page the user is viewing as it is", async () => {
  const t = service({ ownerSessionId: (sessionId) => (sessionId === 'child' ? 's1' : sessionId) });
  try {
    await t.run('open', { targets: ['site/a.html'] });
    const viewed = () => t.visualize.snapshot()[0];
    const before = structuredClone(viewed());
    assert.equal(before.active, 'v1');
    const published = t.events.length;
    const child = (action, input) => t.visualize.execute({ sessionId: 'child', cwd: t.dir, action, input });
    const leftAlone = (action) => {
      assert.equal(t.events.length, published, `${action} sends the panel nothing: no tab switch, no reload`);
      assert.deepEqual(viewed(), before, `${action} leaves the viewed tab's page and revision as they were`);
    };

    const inspected = await child('inspect', { tab: 'v1', viewport: { width: 375, height: 812 } });
    leftAlone('inspect');
    assert.match(inspected.text, /laid out off screen at 375×812/);
    const acted = await child('act', {
      tab: 'v1',
      viewport: { width: 390, height: 844 },
      steps: [{ do: 'click', selector: '#go' }],
    });
    leftAlone('act');
    assert.match(acted.text, /off screen in a freshly loaded page at 390×844/);
  } finally {
    await t.cleanup();
  }
});

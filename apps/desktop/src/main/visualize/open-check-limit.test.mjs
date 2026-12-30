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
    async cleanup() {
      service.dispose();
      await service.settled();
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
      await s.cleanup();
    }
  });
}

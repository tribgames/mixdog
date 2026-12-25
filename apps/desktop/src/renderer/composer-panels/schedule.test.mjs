import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
globalThis.getComputedStyle = window.getComputedStyle.bind(window);

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { OPEN_TASK_SESSION_EVENT } = await import('../agent-task-events.ts');
const { publishConversationRuns } = await import('../conversation-run-store.ts');
const { DESKTOP_TOAST_EVENT } = await import('../desktop-toasts.tsx');
const { NEW_SCHEDULE_REQUEST_EVENT } = await import('../routine-editor-request.ts');
const { resetSidebarReferenceCache, updateSidebarReference } = await import('../sidebar-reference-cache.ts');
const { default: SchedulePanel } = await import('./schedule.tsx');

const MINUTE = 60_000;
const at = (ms) => new Date(Date.now() + ms).toISOString();
const schedule = (name, more = {}) => ({ name, enabled: true, whenCron: '0 9 * * *', nextFireAt: at(MINUTE), ...more });

/** The panel over a core that holds `schedules`, with what was asked of it and of the app's shell. */
async function open(t, schedules, { answer = async () => null, working = [], read, ...props } = {}) {
  resetSidebarReferenceCache();
  let held = schedules;
  const calls = [];
  window.mixdogDesktop = {
    sections: toolModulesSource().sections,
    async invokeCapability({ capability, args }) {
      if (capability === 'getChannelSetup') return { value: read ? await read() : { schedules: held } };
      calls.push([capability, ...args]);
      return { value: await answer(capability) };
    },
  };
  const asked = [];
  const listen = (name, tell) => {
    const hear = (event) => asked.push(tell(event.detail));
    window.addEventListener(name, hear);
    t.after(() => window.removeEventListener(name, hear));
  };
  listen(OPEN_TASK_SESSION_EVENT, ({ sessionId }) => ['chat', sessionId]);
  listen(NEW_SCHEDULE_REQUEST_EVENT, () => ['page']);
  listen(DESKTOP_TOAST_EVENT, ({ text, details }) => ['toast', text, ...(details ? [details] : [])]);

  const host = document.createElement('section');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => {
      root.unmount();
      publishConversationRuns([]);
    });
    host.remove();
  });
  const run = (names) =>
    act(async () =>
      publishConversationRuns(
        names.map((sourceName) => ({ id: sourceName, working: true, sourceType: 'schedule', sourceName }))
      )
    );
  await run(working);
  const show = (shown) =>
    act(async () =>
      root.render(
        shown &&
          React.createElement(SchedulePanel, {
            sessionId: 's1',
            readOnly: false,
            close: () => asked.push(['close']),
            ...props,
          })
      )
    );
  await show(true);
  const row = (name) =>
    [...host.querySelectorAll('[role="listitem"]')].find(
      (item) => item.querySelector('.agent-pool-name').textContent === name
    );
  const press = (button) => act(async () => button.click());
  const actions = (name) => [...row(name).querySelectorAll('[role="group"] button')];
  return {
    host,
    calls,
    asked,
    run,
    row,
    press,
    show,
    hold: (next) => (held = next),
    names: () => [...host.querySelectorAll('.agent-pool-name')].map(({ textContent }) => textContent),
    state: (name) => row(name).querySelector('.agent-activity-status').textContent,
    reason: (name) => row(name).querySelector('.composer-schedule-reason')?.textContent ?? '',
    unfold: (name) => press(row(name).querySelector('.composer-schedule-more')),
    actions,
    act: (name, label) => press(actions(name).find((button) => button.textContent === label)),
  };
}

test('what runs comes first, then the soonest next, each with how its last run ended', async (t) => {
  const panel = await open(
    t,
    [
      schedule('off', { enabled: false }),
      schedule('later', { nextFireAt: at(40 * MINUTE), lastSuccessAt: at(-MINUTE) }),
      schedule('broken', { nextFireAt: at(20 * MINUTE), lastSuccessAt: at(-9 * MINUTE), lastFailedAt: at(-MINUTE) }),
      schedule('digest', { nextFireAt: at(50 * MINUTE) }),
    ],
    { working: ['digest'] }
  );
  assert.deepEqual(panel.names(), ['digest', 'broken', 'later', 'off']);
  assert.equal(panel.state('digest'), 'Running');
  assert.equal(panel.state('broken'), 'Failed·in 20 minutes');
  assert.equal(panel.state('later'), 'Success·in 40 minutes');
  assert.equal(panel.state('off'), 'Paused');
  assert.ok(panel.row('digest').querySelector('.step-ring'));
  assert.ok(panel.row('broken').querySelector('.composer-readout-dot'));
  const chip = panel.host.querySelector('.composer-island-tab');
  assert.match(chip.textContent, /^Schedules.*4/);
  assert.ok(chip.querySelector('.composer-island-mark-slot'));
  await panel.run([]);
  assert.deepEqual(panel.names(), ['broken', 'later', 'digest', 'off'], 'a run that ended leaves the top');
  assert.equal(chip.querySelector('.composer-island-mark-slot'), null);
});

test('a failure tells its reason where the core knows one, and no other', async (t) => {
  const panel = await open(t, [
    schedule('five', { enabled: false, consecutiveFailures: 5, lastFailedAt: at(-MINUTE) }),
    schedule('lost', { lastSuccessAt: at(-MINUTE), undelivered: { count: 1, failed: true, error: 'queue is full' } }),
    schedule('once', { lastFailedAt: at(-MINUTE) }),
    schedule('orphan', { enabled: false, ownerProblem: 'owner-deleted' }),
  ]);
  assert.equal(panel.reason('five'), 'Paused after 5 failures in a row');
  assert.equal(panel.state('five'), 'Failed·Paused');
  assert.equal(panel.reason('lost'), 'queue is full');
  assert.match(panel.state('lost'), /^Failed·/);
  assert.equal(panel.reason('once'), '');
  assert.notEqual(panel.reason('orphan'), '');
  await panel.unfold('orphan');
  assert.deepEqual(
    panel.actions('orphan').map(({ textContent }) => textContent),
    ['Run now', 'Resume routine'],
    'a bot that is gone has no chat to open'
  );
});

test('run now starts one run at a time, tells its end and keeps the reason of a failure', async (t) => {
  let settle;
  const panel = await open(
    t,
    [schedule('digest', { owner: 'gh' }), schedule('weekly', { nextFireAt: at(9 * MINUTE) })],
    {
      answer: () => new Promise((resolve, reject) => (settle = { resolve, reject })),
    }
  );
  await panel.unfold('digest');
  await panel.act('digest', 'Run now');
  assert.deepEqual(panel.calls, [['runScheduleNow', 'digest']]);
  assert.equal(panel.state('digest'), 'Running');
  assert.equal(panel.actions('digest').length, 0, 'what was pressed folds its row');
  assert.equal(document.activeElement, panel.row('digest').querySelector('.composer-schedule-more'));
  await panel.unfold('weekly');
  assert.equal(panel.actions('weekly')[0].disabled, true);

  await act(async () => settle.reject(new Error('no route to model')));
  assert.equal(panel.reason('digest'), 'no route to model');
  assert.deepEqual(panel.asked, [['toast', 'Couldn\'t run "digest".', 'no route to model']]);

  await panel.unfold('digest');
  assert.equal(panel.actions('weekly').length, 0, 'one row is unfolded at a time');
  await panel.act('digest', 'Run now');
  assert.equal(panel.reason('digest'), '');
  panel.hold([schedule('digest', { owner: 'gh', lastSuccessAt: at(0) })]);
  await act(async () => settle.resolve());
  assert.deepEqual(panel.asked.at(-1), ['toast', '"digest" finished. Its result is in the bot\'s chat.']);
  assert.match(panel.state('digest'), /^Success·/, 'its end is read once the run is over');
});

test('one press is one run, also when the panel closes and opens again under it', async (t) => {
  let settle;
  const panel = await open(t, [schedule('digest')], { answer: () => new Promise((resolve) => (settle = resolve)) });
  await panel.unfold('digest');
  const [runNow] = panel.actions('digest');
  await act(async () => {
    runNow.click();
    runNow.click();
  });
  assert.deepEqual(panel.calls, [['runScheduleNow', 'digest']]);

  await panel.show(false);
  await panel.show(true);
  assert.equal(panel.state('digest'), 'Running');
  await panel.unfold('digest');
  await panel.act('digest', 'Run now');
  assert.equal(panel.calls.length, 1);

  panel.hold([schedule('digest', { lastSuccessAt: at(0) })]);
  await act(async () => settle());
  assert.match(panel.state('digest'), /^Success·/);
  await panel.act('digest', 'Run now');
  assert.equal(panel.calls.length, 2, 'the run that ended lets the next one start');
  await act(async () => settle());
});

test('pause and resume switch the schedule, and a refusal is told', async (t) => {
  let refuse = false;
  const panel = await open(t, [schedule('digest')], {
    answer: async () => {
      if (refuse) throw new Error('disk full');
    },
  });
  await panel.unfold('digest');
  panel.hold([schedule('digest', { enabled: false })]);
  await panel.act('digest', 'Pause routine');
  assert.deepEqual(panel.calls, [['setScheduleEnabled', 'digest', false]]);
  assert.equal(panel.state('digest'), 'Paused');
  refuse = true;
  await panel.unfold('digest');
  await panel.act('digest', 'Resume routine');
  assert.deepEqual(panel.calls.at(-1), ['setScheduleEnabled', 'digest', true]);
  assert.deepEqual(panel.asked, [['toast', "Couldn't turn the schedule on or off.", 'disk full']]);
  assert.equal(panel.state('digest'), 'Paused');
});

test('a row opens the Schedules page and its action the chat of its bot, and both close the panel', async (t) => {
  const { agentHomeSessionId } = await import(
    '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs'
  );
  const chat = agentHomeSessionId('gh');
  const panel = await open(t, [schedule('digest', { owner: 'gh' })]);
  await panel.press(panel.row('digest').querySelector('button'));
  assert.deepEqual(panel.asked, [['close'], ['page']]);
  await panel.unfold('digest');
  await panel.act('digest', 'Open chat');
  assert.deepEqual(panel.asked.slice(2), [['close'], ['chat', chat]]);

  const there = await open(t, [schedule('digest', { owner: 'gh' })], { sessionId: chat });
  await there.unfold('digest');
  assert.equal(there.actions('digest').length, 2, "in the bot's own chat there is none to open");
});

test('while the link is down the rows can be read and nothing starts', async (t) => {
  const panel = await open(t, [schedule('digest', { owner: 'gh' })], { readOnly: true });
  assert.equal(panel.state('digest'), 'in 1 minute');
  await panel.unfold('digest');
  for (const label of ['Run now', 'Pause routine']) await panel.act('digest', label);
  assert.deepEqual(panel.calls, []);
});

test('no schedule says so, and a list that cannot be read again keeps its rows', async (t) => {
  const empty = await open(t, []);
  assert.equal(empty.host.querySelector('.composer-island-pbody').textContent, 'No schedules.');

  const failing = await open(t, [], {
    read: async () => {
      throw new Error('gone');
    },
  });
  assert.equal(failing.host.querySelector('[role="status"]').textContent, 'Could not refresh the schedule list.');
  assert.doesNotMatch(failing.host.textContent, /No schedules/);
  await act(async () => updateSidebarReference('channelSetup', { schedules: [schedule('digest')] }));
  assert.deepEqual(failing.names(), ['digest']);
});

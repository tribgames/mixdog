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
const { resetSidebarReferenceCache } = await import('../sidebar-reference-cache.ts');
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

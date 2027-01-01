import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';

async function mountSchedules(t, invokeCapability, { agents = [], leadStatus = {}, ...host } = {}) {
  const { document, root, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'FormData'],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  Object.defineProperty(window.navigator, 'userAgent', { value: `${window.navigator.userAgent} Electron/38.0.0` });
  const { SchedulesPane } = await import('./SchedulesView.tsx');
  const { requestNewSchedule } = await import('./routine-editor-request.ts');
  const { resetSidebarReferenceCache, updateSidebarReference } = await import('./sidebar-reference-cache.ts');
  resetSidebarReferenceCache();
  t.after(resetSidebarReferenceCache);
  const source = toolModulesSource();
  source.publishSection('agents', agents);
  source.publishSection('projects', []);
  const api = {
    ...host,
    sections: source.sections,
    async invokeCapability(request) {
      if (request.capability === 'getLeadStatus') return { value: { created: true, ...leadStatus } };
      return invokeCapability(request);
    },
  };
  const name = () => document.querySelector('input[name="schedule-name"]');
  const instructions = () => document.querySelector('textarea[name="schedule-instructions"]');
  const submit = () =>
    document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  await act(async () => root.render(React.createElement(SchedulesPane, { api })));
  return { document, window, name, instructions, submit, requestNewSchedule, updateSidebarReference };
}

test('a first schedule save is usable before refresh settles, without discarding a newer draft', async (t) => {
  const write = Promise.withResolvers();
  const refresh = Promise.withResolvers();
  const saves = [];
  const { document, name, instructions, submit, requestNewSchedule } = await mountSchedules(
    t,
    ({ capability, args }) => {
      if (capability === 'getChannelSetup') return saves.length ? refresh.promise : { value: { schedules: [] } };
      if (capability === 'saveSchedule') {
        saves.push(args[0]);
        return write.promise;
      }
      return { value: null };
    }
  );

  await act(async () => document.querySelector('.schedules-add').click());
  name().value = 'daily-report';
  instructions().value = 'Summarize the report';
  await act(async () => {
    submit();
    submit();
  });
  assert.equal(name().disabled, true);

  await act(async () => requestNewSchedule('lead'));
  await act(async () => {
    write.resolve({
      value: {
        name: 'daily-report',
        whenCron: '0 9 * * *',
        instructions: 'Summarize the report',
        owner: 'lead',
        enabled: true,
      },
    });
  });
  assert.equal(name().disabled, false, 'the newer draft unlocks on the write receipt, before the list refresh');
  assert.equal(name().value, '', 'the first save does not close or replace the newer draft');
  await act(async () => document.querySelector('[aria-label="Close schedule editor"]').click());
  await act(async () => document.querySelector('.routines-open').click());
  assert.equal(name().value, 'daily-report');
  assert.equal(instructions().value, 'Summarize the report');
  assert.equal(name().disabled, false);

  await act(async () => refresh.reject(new Error('channel read failed')));
  // The failed refresh heads its notice; the read's own error is behind Show details.
  const status = document.querySelector('.schedules-page [role="status"]');
  assert.match(status.textContent, /Could not refresh the schedule list\./);
  await act(async () => status.querySelector('[aria-expanded]').click());
  assert.match(status.querySelector('.error-notice-details').textContent, /channel read failed/);
  assert.equal(name().value, 'daily-report');
  assert.equal(saves.length, 1, 'neither double submit nor a failed refresh causes a duplicate write');
});

test('late save outcomes preserve a newer same-name row and report rejection outside a replacement draft', async (t) => {
  const original = { name: 'daily-report', whenCron: '0 9 * * *', instructions: 'Original', owner: 'lead' };
  const newer = { ...original, instructions: 'Newer catalog instructions' };
  const unrelated = { ...original, name: 'another-report' };
  const receipt = Promise.withResolvers();
  const rejection = Promise.withResolvers();
  const refresh = Promise.withResolvers();
  let writes = 0;
  const { document, window, name, instructions, submit, requestNewSchedule, updateSidebarReference } =
    await mountSchedules(t, ({ capability }) => {
      if (capability === 'getChannelSetup') return writes ? refresh.promise : { value: { schedules: [original] } };
      if (capability === 'saveSchedule') return ++writes === 1 ? receipt.promise : rejection.promise;
      return { value: null };
    });
  const openReport = () =>
    [...document.querySelectorAll('.routines-open')]
      .find((button) => button.textContent.includes('daily-report'))
      .click();
  const toasts = [];
  const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
  window.addEventListener(DESKTOP_TOAST_EVENT, (event) => toasts.push(event.detail));

  await act(async () => openReport());
  instructions().value = 'Instructions from the pending write';
  await act(async () => submit());
  await act(async () => updateSidebarReference('channelSetup', { schedules: [newer, unrelated] }));
  await act(async () =>
    receipt.resolve({ value: { ...original, instructions: 'Instructions from the pending write' } })
  );

  await act(async () => openReport());
  assert.equal(instructions().value, 'Newer catalog instructions', 'a late receipt must not replace the observed row');
  assert.match(document.querySelector('.schedules-page').textContent, /another-report/);

  await act(async () => submit());
  await act(async () => requestNewSchedule('lead'));
  name().value = 'replacement-draft';
  await act(async () => {
    rejection.reject(
      Object.assign(new Error('duplicate'), { code: 'SCHEDULE_NAME_TAKEN', details: { name: 'daily-report' } })
    );
  });
  assert.equal(name().value, 'replacement-draft');
  assert.equal(name().disabled, false);
  assert.doesNotMatch(document.querySelector('.mx-dialog-card').textContent, /already exists/);
  assert.deepEqual(
    toasts.map(({ tone, text }) => [tone, text]),
    [['error', 'A schedule named "daily-report" already exists.']]
  );
  await act(async () => refresh.resolve({ value: { schedules: [newer, unrelated] } }));
});

test('a refused Enabled switch in the editor flips back, so Save keeps the stored value', async (t) => {
  const stored = { name: 'daily-report', whenCron: '0 9 * * *', instructions: 'Report', owner: 'lead', enabled: true };
  const toggles = [];
  const saves = [];
  const { document, submit } = await mountSchedules(t, ({ capability, args }) => {
    if (capability === 'getChannelSetup') return { value: { schedules: [stored] } };
    if (capability === 'setScheduleEnabled') {
      toggles.push(args);
      throw new Error('toggle refused');
    }
    if (capability === 'saveSchedule') {
      saves.push(args[0]);
      return { value: args[0] };
    }
    return { value: null };
  });
  await act(async () => document.querySelector('.routines-open').click());
  const enabled = document.querySelector('.mx-dialog-card [aria-label="Use"]');
  await act(async () => enabled.click());
  assert.deepEqual(toggles, [['daily-report', false]]);
  assert.equal(enabled.checked, true);
  await act(async () => submit());
  assert.deepEqual(
    saves.map((entry) => entry.enabled),
    [true]
  );
});

function frequencyControls(document, window) {
  const trigger = () => document.querySelector('button[aria-label="Frequency"]');
  const cron = () => document.querySelector('input[aria-label="Cron expression"]');
  const clock = () => document.querySelector('input[name="schedule-clock"]');
  const saveButton = () => document.querySelector('.mx-dialog-card button[type="submit"]');
  const choose = async (label) => {
    await act(async () => trigger().click());
    const option = [...document.querySelectorAll('[role="option"]')].find((item) => item.textContent === label);
    await act(async () => option.click());
  };
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  const type = async (input, value) => {
    await act(async () => {
      setValue.call(input, value);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  };
  return { trigger, cron, clock, saveButton, choose, type };
}

test('a saved cron no preset matches opens as Custom with its expression and saves unchanged', async (t) => {
  const stored = { name: 'half-hourly', whenCron: '*/30 * * * *', instructions: 'Report', owner: 'lead' };
  const saves = [];
  const { document, window, instructions, submit } = await mountSchedules(t, ({ capability, args }) => {
    if (capability === 'getChannelSetup') return { value: { schedules: [stored] } };
    if (capability === 'saveSchedule') {
      saves.push(args[0]);
      return { value: { ...stored, instructions: args[0].instructions } };
    }
    return { value: null };
  });
  const { trigger, cron, clock, choose, type } = frequencyControls(document, window);
  await act(async () => document.querySelector('.routines-open').click());
  assert.equal(trigger().textContent, 'Custom');
  assert.equal(cron().value, '*/30 * * * *');
  assert.equal(clock(), null, 'Custom shows the expression in place of the time');
  instructions().value = 'Report twice an hour';
  await act(async () => submit());

  await act(async () => document.querySelector('.routines-open').click());
  await choose('Daily');
  assert.equal(cron(), null);
  await choose('Custom');
  assert.equal(cron().value, '*/30 * * * *', 'a trip through a preset keeps the saved expression');
  await act(async () => submit());

  await act(async () => document.querySelector('.routines-open').click());
  await choose('Daily');
  await type(clock(), '10:30');
  await act(async () => submit());
  assert.deepEqual(
    saves.map((entry) => entry.time),
    ['*/30 * * * *', '*/30 * * * *', '30 10 * * *']
  );
});

test('choosing Custom saves the typed expression, and an empty one cannot be saved', async (t) => {
  const saves = [];
  const { document, window, name, instructions, submit } = await mountSchedules(t, ({ capability, args }) => {
    if (capability === 'getChannelSetup') return { value: { schedules: [] } };
    if (capability === 'saveSchedule') {
      saves.push(args[0]);
      return { value: { ...args[0], whenCron: args[0].time } };
    }
    return { value: null };
  });
  const { cron, clock, saveButton, choose, type } = frequencyControls(document, window);
  await act(async () => document.querySelector('.schedules-add').click());
  name().value = 'build-watch';
  instructions().value = 'Check the build';
  await choose('Custom');
  assert.equal(clock(), null);
  assert.equal(cron().value, '');
  assert.equal(saveButton().disabled, true);
  await type(cron(), '   ');
  assert.equal(saveButton().disabled, true, 'a blank expression is still empty');
  await type(cron(), '*/15 9-18 * * 1-5');
  assert.equal(saveButton().disabled, false);
  await act(async () => submit());
  assert.deepEqual(
    saves.map((entry) => [entry.name, entry.time]),
    [['build-watch', '*/15 9-18 * * 1-5']]
  );
  assert.equal(document.querySelector('.mx-dialog-card'), null, 'an accepted save closes the editor');
});

const MEMO = { kind: 'audio', name: 'memo.mp3', mimeType: 'audio/mpeg', data: 'SUQz' };
const CLIP = { kind: 'video', name: 'clip.mp4', mimeType: 'video/mp4', data: 'AAAA' };
const mediaSchedule = (fields) => ({
  name: 'listen',
  whenCron: '0 9 * * *',
  instructions: 'Listen',
  owner: 'lead',
  attachments: [MEMO, CLIP],
  ...fields,
});

test('a reopened schedule shows its audio and video as chips and saves them again', async (t) => {
  const saves = [];
  const { document, submit } = await mountSchedules(t, ({ capability, args }) => {
    if (capability === 'getChannelSetup') return { value: { schedules: [mediaSchedule()] } };
    if (capability === 'saveSchedule') saves.push(args[0]);
    return { value: capability === 'saveSchedule' ? mediaSchedule() : null };
  });
  await act(async () => document.querySelector('.routines-open').click());
  const cards = [...document.querySelectorAll('.mx-dialog-card .attachment-card')];
  assert.deepEqual(
    cards.map((card) => card.querySelector('svg.lucide').getAttribute('class')),
    ['lucide lucide-music', 'lucide lucide-video']
  );
  assert.match(cards[0].textContent, /memo\.mp3/);
  await act(async () => submit());
  assert.deepEqual(saves[0].attachments, [MEMO, CLIP]);
});

const HASH = 'ab'.repeat(32);
const stored = (file, size, as = 'base64') => ({ ...file, size, data: { $blobRef: `sha256:${HASH}`, as } });
const STORED_FILES = [
  stored(CLIP, 19 * 1024 * 1024),
  stored({ kind: 'image', name: 'chart.png', mimeType: 'image/png' }, 3),
  stored({ kind: 'text', name: 'notes.txt', mimeType: 'text/plain' }, 7, 'text'),
];

/** The editor of a schedule whose files the PC answered by reference; `reads` are the files read from it. */
async function mountStoredFiles(t, save = () => null) {
  const calls = [];
  const view = await mountSchedules(t, ({ capability, args }) => {
    calls.push([capability, args]);
    if (capability === 'getChannelSetup') {
      return { value: { schedules: [mediaSchedule({ attachments: STORED_FILES })] } };
    }
    return { value: capability === 'saveSchedule' ? save(args[0]) : null };
  });
  const reads = [];
  view.window.mixdogDesktop = {
    readStoredFile: async (...args) => {
      reads.push(args);
      return args[1] === 7 ? Buffer.from('메모\n').toString('base64') : 'AAAA';
    },
  };
  await act(async () => document.querySelector('.routines-open').click());
  const cards = () => [...document.querySelectorAll('.mx-dialog-card .attachment-card')];
  const argsOf = (name) => calls.filter(([capability]) => capability === name).map(([, args]) => args);
  return { ...view, reads, cards, argsOf };
}

test('files the PC keeps are listed by reference and saved as they are, their bytes never read', async (t) => {
  const { submit, reads, cards, argsOf } = await mountStoredFiles(t, (entry) => entry);
  assert.deepEqual(argsOf('getChannelSetup')[0], [{ attachments: 'reference' }]);
  assert.match(cards()[0].dataset.tooltip, /^clip\.mp4 · 19(\.0)? MB$/);
  assert.match(cards()[1].textContent, /chart\.png/);
  await act(async () => cards()[2].querySelector('.attachment-card-remove').click());
  await act(async () => submit());
  const [[entry, options]] = argsOf('saveSchedule');
  assert.deepEqual(entry.attachments, STORED_FILES.slice(0, 2));
  assert.deepEqual(options, { attachments: 'reference' });
  assert.deepEqual(reads, []);
});

test('a save naming a file the PC no longer has says which one to take out', async (t) => {
  const { submit } = await mountStoredFiles(t, () => {
    const data = { reason: 'blobNotFound', digest: `sha256:${HASH}` };
    throw Object.assign(new Error('blobNotFound'), { detail: { kind: 'rpc', reason: data.reason, data } });
  });
  await act(async () => submit());
  const notice = document.querySelector('.mx-dialog-notes .error-notice');
  assert.match(notice.textContent, /Couldn't save the schedule\./);
  assert.equal(
    notice.querySelector('.error-notice-recovery')?.textContent,
    'clip.mp4 could not be read back. Remove it and attach it again.'
  );
});

test('an interval opens with its values, follows its fields and saves its minutes and first run', async (t) => {
  const firstAt = new Date(2030, 0, 1, 15, 0, 27).toISOString();
  const stored = { name: 'limit', everyMinutes: 305, firstAt, instructions: 'Hi', owner: 'lead' };
  const saves = [];
  // The first run of a new interval is the next full hour: no hour may pass between the choice and its check.
  t.mock.timers.enable({ apis: ['Date'], now: new Date(2029, 5, 1, 10, 30).getTime() });
  const { document, window, name, instructions, submit } = await mountSchedules(t, ({ capability, args }) => {
    if (capability === 'getChannelSetup') return { value: { schedules: [stored] } };
    if (capability === 'saveSchedule') {
      saves.push(args[0]);
      return { value: { ...stored, ...args[0] } };
    }
    return { value: null };
  });
  const { trigger, saveButton, choose, type } = frequencyControls(document, window);
  const field = (label) => document.querySelector(`.mx-dialog-card input[aria-label="${label}"]`);
  assert.match(document.querySelector('.routines-open').textContent, /Every 5 hours 5 minutes/);
  await act(async () => document.querySelector('.routines-open').click());
  assert.equal(trigger().textContent, 'Interval');
  assert.deepEqual(
    [field('Hours').value, field('Minutes').value, field('First run').value.slice(0, 16)],
    ['5', '5', '2030-01-01T15:00']
  );
  assert.equal(document.querySelector('.mx-dialog-card form small'), null, 'the fields carry no notes');
  await act(async () => submit());
  assert.deepEqual([saves[0].everyMinutes, saves[0].firstAt], [305, firstAt], 'an untouched first run stays whole');
  assert.equal('time' in saves[0] || 'at' in saves[0], false);

  await act(async () => document.querySelector('.schedules-add').click());
  name().value = 'half';
  instructions().value = 'Hi';
  await choose('Interval');
  const first = new Date(field('First run').value);
  assert.equal(first.getMinutes(), 0);
  assert.ok(first > new Date() && first - Date.now() <= 3_600_000, 'the next full hour');
  await type(field('Hours'), '0');
  await type(field('Minutes'), '0');
  assert.equal(saveButton().disabled, true);
  await type(field('Minutes'), '30');
  assert.equal(saveButton().disabled, false);
  await act(async () => submit());
  assert.deepEqual([saves[1].everyMinutes, saves[1].firstAt], [30, first.toISOString()]);
});

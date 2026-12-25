// Renaming a schedule from its edit dialog: the name field is editable and the
// saved payload carries the old name (the key) plus the new one.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});
globalThis.FormData = window.FormData;
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
Object.defineProperty(window.navigator, 'userAgent', {
  configurable: true,
  value: `${window.navigator.userAgent} Electron/38.0.0`,
});

const { resetSidebarReferenceCache, updateSidebarReference } = await import('./sidebar-reference-cache.ts');
const { SchedulesPane } = await import('./SchedulesView.tsx');
const { publishMixyStatus, resetMixyStatus } = await import('./mixy-identity.ts');

test('the edit dialog name is enabled, and a changed name saves old name + newName', async () => {
  resetSidebarReferenceCache();
  updateSidebarReference('channelSetup', {
    schedules: [{ name: 'daily-report', whenCron: '0 9 * * *', instructions: 'Report', enabled: true, owner: 'lead' }],
    webhooks: [],
  });
  updateSidebarReference('projects', []);
  updateSidebarReference('agents', []);
  const saves = [];
  const api = {
    invokeCapability(request) {
      if (request.capability === 'getLeadStatus') return Promise.resolve({ value: { created: true } });
      if (request.capability === 'saveSchedule') {
        saves.push(request.args[0]);
        return Promise.resolve({ value: {} });
      }
      return new Promise(() => {});
    },
  };
  const root = createRoot(document.querySelector('main'));
  try {
    await act(async () => root.render(React.createElement(SchedulesPane, { api, active: true })));
    await act(async () => document.querySelector('.routines-open').click());
    const input = document.querySelector('input[name="schedule-name"]');
    assert.equal(input.disabled, false, 'the name is editable while editing');
    assert.equal(input.maxLength, 64);
    const submit = () =>
      act(async () =>
        document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
      );
    input.value = 'morning-report';
    await submit();
    assert.equal(saves.length, 1);
    assert.equal(saves[0].name, 'daily-report');
    assert.equal(saves[0].newName, 'morning-report');
    assert.equal(saves[0].overwrite, true);
  } finally {
    await act(async () => root.unmount());
  }
});

/** Open the one-shot's editor, apply `edit` to the form, save; resolves the saved entry. */
async function saveOneShot(whenAt, edit) {
  resetSidebarReferenceCache();
  updateSidebarReference('channelSetup', {
    schedules: [{ name: 'once', whenAt, instructions: 'Report', enabled: true, owner: 'lead' }],
    webhooks: [],
  });
  updateSidebarReference('projects', []);
  updateSidebarReference('agents', []);
  const saves = [];
  const api = {
    invokeCapability(request) {
      if (request.capability === 'getLeadStatus') return Promise.resolve({ value: { created: true } });
      if (request.capability === 'saveSchedule') {
        saves.push(request.args[0]);
        return Promise.resolve({ value: {} });
      }
      return new Promise(() => {});
    },
  };
  const root = createRoot(document.querySelector('main'));
  try {
    await act(async () => root.render(React.createElement(SchedulesPane, { api, active: true })));
    await act(async () => document.querySelector('.routines-open').click());
    edit();
    await act(async () =>
      document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    );
    assert.equal(saves.length, 1);
    return saves[0];
  } finally {
    await act(async () => root.unmount());
  }
}

test('renaming a one-shot without touching its time sends the saved instant whole, not cut to the minute', async () => {
  const whenAt = '2030-01-02T03:04:05.678Z';
  const saved = await saveOneShot(whenAt, () => {
    document.querySelector('input[name="schedule-name"]').value = 'renamed';
  });
  assert.equal(saved.newName, 'renamed');
  assert.equal(saved.at, whenAt, 'an untouched time is the saved instant');
});

test('an edited one-shot time is sent as typed', async () => {
  const saved = await saveOneShot('2030-01-02T03:04:05.678Z', () => {
    document.querySelector('input[name="schedule-at"]').value = '2030-02-01T09:30';
  });
  assert.equal(saved.at, '2030-02-01T09:30');
});

test('saving an edit without changing the name carries no newName', async () => {
  resetSidebarReferenceCache();
  updateSidebarReference('channelSetup', {
    schedules: [{ name: 'daily-report', whenCron: '0 9 * * *', instructions: 'Report', enabled: true }],
    webhooks: [],
  });
  updateSidebarReference('projects', []);
  updateSidebarReference('agents', []);
  const saves = [];
  const api = {
    invokeCapability(request) {
      if (request.capability === 'getLeadStatus') return Promise.resolve({ value: { created: true } });
      if (request.capability === 'saveSchedule') {
        saves.push(request.args[0]);
        return Promise.resolve({ value: {} });
      }
      return new Promise(() => {});
    },
  };
  const root = createRoot(document.querySelector('main'));
  try {
    await act(async () => root.render(React.createElement(SchedulesPane, { api, active: true })));
    await act(async () => document.querySelector('.routines-open').click());
    await act(async () =>
      document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    );
    assert.equal(saves[0].name, 'daily-report');
    assert.equal(Object.hasOwn(saves[0], 'newName'), false);
  } finally {
    await act(async () => root.unmount());
  }
});

const DAILY = {
  name: 'daily-report',
  whenCron: '0 9 * * *',
  instructions: 'Report',
  enabled: true,
  owner: 'lead',
  createdAt: '2026-01-01T00:00:00.000Z',
};

/** The schedule's editor with text typed into it; `tell` publishes what another client left stored. */
async function openEdited(t) {
  resetMixyStatus({ created: true });
  resetSidebarReferenceCache();
  const tell = (schedules) => act(async () => updateSidebarReference('channelSetup', { schedules, webhooks: [] }));
  await tell([DAILY]);
  updateSidebarReference('projects', []);
  updateSidebarReference('agents', []);
  const saves = [];
  const api = {
    invokeCapability(request) {
      if (request.capability === 'saveSchedule') {
        saves.push(request.args[0]);
        return Promise.resolve({ value: {} });
      }
      if (request.capability === 'setScheduleEnabled') return Promise.resolve({ value: {} });
      return new Promise(() => {});
    },
  };
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    resetMixyStatus();
  });
  await act(async () => root.render(React.createElement(SchedulesPane, { api, active: true })));
  await act(async () => document.querySelector('.routines-open').click());
  const text = () => document.querySelector('textarea[name="schedule-instructions"]');
  text().value = 'Typed here';
  return {
    saves,
    tell,
    text,
    notice: () => document.querySelector('.schedules-editor-dialog .changed-elsewhere'),
    name: () => document.querySelector('input[name="schedule-name"]'),
    title: () => document.querySelector('#schedules-dialog-title').textContent,
    save: () =>
      act(async () =>
        document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
      ),
  };
}

const RENAMED = { ...DAILY, name: 'morning-report' };
const UNRELATED = { ...DAILY, name: 'other', createdAt: '2026-01-02T00:00:00.000Z' };
for (const [what, stored] of [
  ['renamed', [RENAMED]],
  ['renamed as an alike one was made', [UNRELATED, RENAMED]],
  ['renamed as another one took its old name', [{ ...UNRELATED, name: DAILY.name }, RENAMED]],
])
  test(`a schedule open here that another client ${what} is edited under its new name`, async (t) => {
    const { name, notice, save, saves, tell, text, title } = await openEdited(t);
    await tell(stored);
    assert.equal(text().value, 'Typed here');
    assert.equal(name().value, 'morning-report');
    assert.equal(title(), 'Edit scheduled task');
    assert.match(notice().textContent, /Changed elsewhere · Load again/);
    await save();
    const [saved] = saves;
    assert.deepEqual(
      [saved.name, saved.newName, saved.overwrite, saved.createdAt, saved.instructions],
      ['morning-report', undefined, true, DAILY.createdAt, 'Typed here']
    );
  });

test('a name typed here stays over the one another client gave, and renames that schedule', async (t) => {
  const { name, save, saves, tell } = await openEdited(t);
  name().value = 'mine';
  await tell([RENAMED]);
  assert.equal(name().value, 'mine');
  await save();
  assert.deepEqual([saves[0].name, saves[0].newName], ['morning-report', 'mine']);
});

for (const [what, stored] of [
  ['deleted', []],
  ['deleted while an alike one was made', [UNRELATED]],
])
  test(`a schedule open here that another client ${what} becomes a new one with its edits`, async (t) => {
    const { notice, save, saves, tell, text, title } = await openEdited(t);
    assert.equal(notice(), null);
    assert.equal(title(), 'Edit scheduled task');
    await tell(stored);
    assert.equal(text().value, 'Typed here');
    assert.equal(notice()?.textContent, 'Changed elsewhere');
    assert.equal(title(), 'Create scheduled task');
    await save();
    const [saved] = saves;
    assert.deepEqual(
      [saved.name, saved.instructions, saved.overwrite, saved.newName, saved.createdAt],
      ['daily-report', 'Typed here', undefined, undefined, undefined]
    );
  });

test('a schedule open here that another client changed keeps its edits until it is loaded again', async (t) => {
  const { notice, tell, text } = await openEdited(t);
  await tell([{ ...DAILY, lastFiredAt: '2030-01-01T09:00:00.000Z' }]);
  assert.equal(notice(), null, 'a run is no change of the definition');
  await tell([{ ...DAILY, instructions: 'Theirs' }]);
  assert.equal(text().value, 'Typed here');
  assert.match(notice()?.textContent ?? '', /Changed elsewhere · Load again/);
  await act(async () => notice().querySelector('button').click());
  assert.equal(text().value, 'Theirs');
  assert.equal(notice(), null);
});

test('an editor stays with its text when another client deletes the last bot', async (t) => {
  const { text } = await openEdited(t);
  await act(async () => publishMixyStatus({ created: false }));
  assert.equal(text()?.value, 'Typed here');
});

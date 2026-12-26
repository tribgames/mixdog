import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'FormData', 'CustomEvent'],
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { CapabilitySettings, preloadCapabilitySettings } = await import('./CapabilitySettings.tsx');
const { announceSetupChange } = await import('../setup-change-refresh.ts');

const skill = (name, over = {}) => ({
  key: `global:${name}`,
  name,
  sourceKey: 'global',
  state: 'inUse',
  switchable: true,
  editable: true,
  description: 'What it does',
  whenToUse: '',
  ...over,
});

/** The skills settings with `mine` open; `host` holds what the other client writes. */
async function openSkill(t, over) {
  const host = { skills: [skill('mine', over)], content: 'Stored text' };
  const saves = [];
  const value = (capability) => {
    if (capability === 'skillsStatus') return { skills: structuredClone(host.skills) };
    return capability === 'skillContent' ? { content: host.content } : null;
  };
  const api = {
    readCapabilities: async (requests) => requests.map(({ capability }) => ({ ok: true, value: value(capability) })),
    async invokeCapability({ capability, args }) {
      if (capability === 'saveSkill' || capability === 'addSkill') {
        saves.push([capability, args[0]]);
        if (capability === 'saveSkill') throw new Error(`skill not found: ${args[0].originalName}`);
      }
      return { value: value(capability) ?? {}, snapshot: null };
    },
    listProviderModels: async () => [],
    getSnapshot: async () => null,
  };
  await preloadCapabilitySettings(api);
  const root = createRoot(document.querySelector('main'));
  t.after(() => act(async () => root.unmount()));
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  await act(async () =>
    root.render(React.createElement(CapabilitySettings, { api, category: 'user-skills', active: true }))
  );
  await settle();
  const open = document.querySelector('.skills-row-open');
  await act(async () => open.click());
  await settle();
  const text = () => document.querySelector('[name="skill-instructions"]');
  assert.equal(text().value, 'Stored text');
  return {
    host,
    saves,
    text,
    notice: () => document.querySelector('[data-extension-dialog="skill"] .changed-elsewhere'),
    async changeElsewhere(next) {
      Object.assign(host, next);
      await act(async () => announceSetupChange('settings_changed'));
      await settle();
    },
    async save() {
      await act(async () =>
        document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
      );
      await settle();
    },
  };
}

for (const [what, skills] of [
  ['deletes', []],
  ['renames', [skill('renamed')]],
])
  test(`a skill open here that another client ${what} keeps its edits, says so and is saved as that skill again`, async (t) => {
    const links = [{ type: 'tool', value: 'office' }];
    const { changeElsewhere, notice, save, saves, text } = await openSkill(t, { toolDependencies: links });
    text().value = 'Typed here';
    await changeElsewhere({ skills });
    assert.equal(text()?.value, 'Typed here', 'the editor stays with the text');
    assert.equal(notice()?.textContent, 'Changed elsewhere');
    await save();
    assert.deepEqual(saves, [
      [
        'addSkill',
        {
          name: 'mine',
          description: 'What it does',
          whenToUse: '',
          instructions: 'Typed here',
          toolDependencies: links,
        },
      ],
    ]);
    assert.equal(text(), null, 'saved: the editor closes');
  });

test('a skill whose text another client changed keeps the edits until it is loaded again', async (t) => {
  const { changeElsewhere, notice, text } = await openSkill(t);
  text().value = 'Typed here';
  await changeElsewhere({});
  assert.equal(notice(), null, 'nothing changed: nothing to tell');
  await changeElsewhere({ content: 'Their text' });
  assert.equal(text().value, 'Typed here');
  assert.match(notice()?.textContent ?? '', /Changed elsewhere · Load again/);
  await act(async () => notice().querySelector('button').click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  assert.equal(text().value, 'Their text');
  assert.equal(notice(), null);
});

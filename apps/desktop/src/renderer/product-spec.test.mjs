import assert from 'node:assert/strict';
import test from 'node:test';
import { desktopSlashCommandDescription, resolveDesktopSlashCommand } from './slash-commands.ts';
import {
  DEVICE_SETTINGS_CATEGORIES,
  SETTINGS_CATEGORIES,
  categoryForSettingsItem,
  isHarnessCategory,
  settingsCategoriesForSurface,
  settingsCategoryForSurface,
  settingsPagesFor,
} from './settings/settings-items.ts';

test('current slash-command and settings product choices', () => {
  const quitAlias = resolveDesktopSlashCommand('q');
  assert.equal(quitAlias?.action, 'close-task');
  assert.equal(desktopSlashCommandDescription(quitAlias), 'Close this task');
  assert.equal(resolveDesktopSlashCommand('goal')?.action, 'goal');
  assert.equal(
    SETTINGS_CATEGORIES.find((category) => category.value === 'context')?.items.includes('memory-cycles'),
    false
  );
});

test('remote settings hide desktop-local credential categories', () => {
  assert.equal(settingsCategoriesForSurface(true), settingsCategoriesForSurface(true));
  const remoteCategories = settingsCategoriesForSurface(true).map((category) => category.value);
  assert.equal(remoteCategories.includes('providers'), false);
  assert.equal(remoteCategories.includes('mcp'), false);
  assert.equal(remoteCategories.includes('skills'), false);
  assert.equal(remoteCategories.includes('plugins'), false);
  assert.equal(settingsCategoryForSurface('providers', true), 'general');
  assert.equal(settingsCategoryForSurface('providers', false), 'providers');
  assert.equal(settingsCategoryForSurface('mcp', false), 'general');
});

test('each surface lists the pages it can serve', () => {
  const pc = { remote: false, hostOpenAccess: false, serverWindow: false, phone: false };
  const idsOf = (surface) => {
    const { pages, devicePages } = settingsPagesFor({ ...pc, ...surface });
    return { pages: pages.map(({ value }) => value), devicePages: devicePages.map(({ value }) => value) };
  };
  assert.deepEqual(
    idsOf({}).pages,
    settingsCategoriesForSurface(false).map(({ value }) => value)
  );
  assert.deepEqual(idsOf({}).devicePages, []);
  const server = idsOf({ serverWindow: true }).pages;
  for (const page of ['connection', 'auth', 'notifications']) assert.equal(server.includes(page), false, page);
  const browser = idsOf({ remote: true, hostOpenAccess: true });
  assert.equal(browser.pages.includes('auth'), false);
  assert.ok(browser.pages.includes('shortcuts'));
  assert.deepEqual(browser.devicePages, ['skin', 'display', 'composer']);
  const phone = idsOf({ remote: true, hostOpenAccess: true, phone: true });
  assert.equal(phone.pages.includes('shortcuts'), false);
  assert.deepEqual(phone.devicePages, browser.devicePages);
  assert.ok(phone.pages.includes('providers'));
});

test('Settings opens on a setting or on a page of its own', () => {
  assert.equal(categoryForSettingsItem('theme'), 'skin');
  assert.equal(categoryForSettingsItem('update'), 'system');
  assert.equal(categoryForSettingsItem('composer'), 'composer');
  assert.equal(categoryForSettingsItem('providers'), 'providers');
});

test('developer settings are a local-only Support category ahead of shortcuts', () => {
  const developer = SETTINGS_CATEGORIES.find((category) => category.value === 'developer');
  assert.deepEqual(developer && { group: developer.group, items: [...developer.items] }, {
    group: 'Support',
    items: ['developer'],
  });
  const local = settingsCategoriesForSurface(false).map((category) => category.value);
  assert.ok(local.includes('developer'));
  assert.ok(local.indexOf('developer') < local.indexOf('shortcuts'));
  assert.equal(
    settingsCategoriesForSurface(true).some((category) => category.value === 'developer'),
    false
  );
  assert.equal(settingsCategoryForSurface('developer', true), 'general');
  assert.equal(settingsCategoryForSurface('developer', false), 'developer');
});

test('the rail runs in Basics, AI behavior, Integrations, Support and Harness configuration sections, Bots right after General', () => {
  const local = settingsCategoriesForSurface(false);
  const harnessOrder = [
    'harness-system',
    'harness-roles',
    'harness-tools',
    'output-style',
    'delegation',
    'harness-model',
  ];
  assert.deepEqual(
    local.map((category) => category.value),
    [
      'general',
      'bots',
      'notifications',
      'skin',
      'display',
      'composer',
      'context',
      'work',
      'worktrees',
      'providers',
      'models',
      'connection',
      'auth',
      'system',
      'storage',
      'developer',
      'shortcuts',
      'credits',
      'about',
      ...harnessOrder,
    ]
  );
  const groups = local.map((category) => category.group);
  assert.deepEqual(
    groups.filter((group, index) => group !== groups[index - 1]),
    ['Basics', 'AI behavior', 'Integrations', 'Support', 'Harness configuration'],
    'each section is one adjacent run'
  );
  assert.equal(SETTINGS_CATEGORIES.find((category) => category.value === 'bots')?.label, 'Bots');
  const deviceIds = new Set(DEVICE_SETTINGS_CATEGORIES.map((category) => category.value));
  for (const id of harnessOrder) {
    assert.equal(isHarnessCategory(id), true, id);
    assert.equal(deviceIds.has(id), false, `${id} stays a PC-side page`);
    for (const [remote, open] of [
      [false, false],
      [true, false],
      [true, true],
    ]) {
      assert.equal(
        settingsCategoriesForSurface(remote, open).some((category) => category.value === id),
        true,
        `${id} visible for remote=${remote} open=${open}`
      );
      assert.equal(settingsCategoryForSurface(id, remote, open), id);
    }
  }
  assert.equal(isHarnessCategory('system'), false);
  assert.equal(isHarnessCategory('general'), false);
});

test('every surface lists Bots', () => {
  for (const open of [false, true]) {
    assert.equal(
      settingsCategoriesForSurface(true, open).some((category) => category.value === 'bots'),
      true
    );
    assert.equal(settingsCategoryForSurface('bots', true, open), 'bots');
  }
  assert.equal(settingsCategoryForSurface('bots', false), 'bots');
  assert.equal(settingsCategoryForSurface('work', true), 'work');
});

test('Delegation is listed on every surface and the retired Instruction control category lands on it', () => {
  for (const remote of [false, true]) {
    assert.equal(
      settingsCategoriesForSurface(remote, true).some((category) => category.value === 'delegation'),
      true
    );
    assert.equal(
      settingsCategoriesForSurface(remote, true).some((category) => category.value === 'instructions'),
      false
    );
    assert.equal(settingsCategoryForSurface('instructions', remote), 'delegation');
  }
});

test('a host with open access shows remote clients the Providers and Developer pages', () => {
  const trusted = settingsCategoriesForSurface(true, true).map((category) => category.value);
  assert.equal(trusted.includes('providers'), true);
  assert.equal(trusted.includes('developer'), true);
  assert.equal(settingsCategoryForSurface('providers', true, true), 'providers');
  assert.equal(settingsCategoryForSurface('developer', true, true), 'developer');
  // Moved extension pages stay folded into General either way.
  assert.equal(settingsCategoryForSurface('mcp', true, true), 'general');
  assert.equal(
    settingsCategoriesForSurface(true, false).some((category) => category.value === 'providers'),
    false
  );
});

test('Connect to another PC is reachable from the command surface', () => {
  const command = resolveDesktopSlashCommand('connect');
  assert.equal(command?.settingsRow, 'connection');
  assert.equal(desktopSlashCommandDescription(command), 'Connect to another PC');
});

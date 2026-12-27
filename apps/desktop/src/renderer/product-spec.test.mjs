import assert from 'node:assert/strict';
import test from 'node:test';
import { settingsCategoriesForSurface, settingsCategoryForSurface } from './settings/settings-items.ts';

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

import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import i18n, { initUiLanguage, getUiLanguagePreference, setUiLanguagePreference, t, uiFormatLocale } from './i18n';
import { SourceControlViewControls } from './SourceControlViewControls';
import { SourceControlCommitForm } from './SourceControlCommitForm';
import { createAppSideViewDescriptors } from './app-side-view-descriptors';
import { desktopSlashCommandDescription, SLASH_COMMANDS } from './slash-commands';
import { partialStagingWarning, resetModePrompt } from './source-control-confirmations';
import { SUPPORTED_UI_LANGUAGES } from '../shared/ui-language';
import { memoryCacheStorage } from './sw-test-harness.mjs';
import { UI_LANGUAGE_ENTRY, APP_STATE_CACHE_NAME } from './push-notification-bridge';

const catalogs = new Map(
  SUPPORTED_UI_LANGUAGES.filter(({ value }) => value !== 'en').map(({ value }) => [
    value,
    JSON.parse(readFileSync(new URL(`./locales/${value}.json`, import.meta.url), 'utf8')),
  ])
);
for (const [language, catalog] of catalogs) i18n.addResourceBundle(language, 'translation', catalog);
const noop = () => {};
function browser() {
  return installTestDom(null, {
    html: '<!doctype html><body></body>',
    jsdom: { url: 'https://mixdog.test' },
    expose: ['Node', 'Element', 'HTMLElement', 'MutationObserver', 'navigator'],
    globals: { React },
    actEnvironment: false,
  }).restore;
}

test('all selectable languages render source control and slash labels without a DOM translation pass', async () => {
  const close = browser();
  try {
    for (const [language, catalog] of catalogs) {
      await i18n.changeLanguage(language);
      document.body.innerHTML = renderToStaticMarkup(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(SourceControlViewControls, {
            fileCount: 3,
            fileFilter: '',
            historyQuery: '',
            view: 'changes',
            onFileFilterChange: noop,
            onHistoryQueryChange: noop,
            onViewChange: noop,
          }),
          React.createElement(SourceControlCommitForm, {
            branch: 'feature/Changes',
            busy: '',
            commitBlocked: true,
            conflictCount: 0,
            description: '',
            detached: false,
            fileCount: 3,
            selectedFileCount: 3,
            summary: '',
            onCommit: noop,
            onDescriptionChange: noop,
            onSummaryChange: noop,
          })
        )
      );
      assert.equal(document.querySelectorAll('[role="radio"]')[1].textContent, catalog.History, language);
      assert.equal(document.querySelector('input[type=search]').placeholder, catalog.Filter, language);
      assert.equal(
        document.querySelector('.dock-scm-commit input').placeholder,
        catalog['Summary (required)'],
        language
      );
      const commit = document.querySelector('button[type=submit]');
      const category = new Intl.PluralRules(language).select(3);
      assert.equal(
        commit.textContent,
        catalog[`Commit {{count}} files to {{branch}}_${category}`]
          .replace('{{count}}', '3')
          .replace('{{branch}}', 'feature/Changes'),
        language
      );
      assert.equal(commit.title, catalog['Summary (required)'], language);
      assert.equal(createAppSideViewDescriptors(noop).get('source-control').label, catalog['Source Control'], language);
      assert.equal(createAppSideViewDescriptors(noop).get('session-diff').label, catalog.Changes, language);
      assert.equal(desktopSlashCommandDescription(SLASH_COMMANDS[0]), catalog['Start a fresh chat'], language);
    }
  } finally {
    close();
  }
});

test('destructive-action warnings preserve paths, Git modes, and target identifiers', async () => {
  await i18n.changeLanguage('ko');
  const warning = partialStagingWarning([{ path: 'History/Changes.ts' }]);
  assert.ok(warning.includes('History/Changes.ts'));
  assert.ok(
    warning.includes(t('Committing replaces that staged content with the full working-tree version. Continue?'))
  );
  const reset = resetModePrompt('abc123');
  assert.ok(reset.includes('abc123'));
  for (const token of ['soft', 'mixed', 'hard']) assert.ok(reset.includes(token));
  assert.ok(reset.includes(t('Move HEAD and DISCARD every change made after this commit.')));
});

test('a failed catalog load resets a previous language and publishes the actual English fallback', async (context) => {
  const close = browser();
  const previousCaches = Object.getOwnPropertyDescriptor(globalThis, 'caches');
  const caches = memoryCacheStorage();
  Object.defineProperty(globalThis, 'caches', { value: caches, configurable: true });
  context.mock.method(console, 'warn', () => {});
  try {
    await i18n.changeLanguage('ko');
    setUiLanguagePreference('de');
    await initUiLanguage(async () => {
      throw new Error('offline catalog');
    });
    assert.equal(t('History'), 'History');
    assert.equal(document.documentElement.lang, 'en');
    assert.equal(uiFormatLocale(), 'en');
    assert.equal(await (await caches.peek(APP_STATE_CACHE_NAME).match(UI_LANGUAGE_ENTRY)).text(), 'en');
    assert.equal(getUiLanguagePreference(), 'de', 'the saved choice survives a transient network failure');
  } finally {
    if (previousCaches) Object.defineProperty(globalThis, 'caches', previousCaches);
    else delete globalThis.caches;
    close();
  }
});

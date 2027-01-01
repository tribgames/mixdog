// Shared input contract for synchronization, diagnostics and generated projections.
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { collectUiKeys, PLURAL_SUFFIX } from './source-keys.mjs';
import { TOOL_RESULT_UI_KEYS } from '../../../../src/runtime/shared/tool-result-summary.mjs';
import { DEVELOPER_SECTIONS } from '../../../../src/runtime/shared/developer-options.mjs';

/** Every phrase the registry hands the Developer panel (settings/developer-panel.tsx
 *  translates them at render time, so no `t('…')` literal exists in source):
 *  section and option labels, descriptions and warnings. */
export function developerOptionUiKeys() {
  return DEVELOPER_SECTIONS.flatMap((section) => [
    section.label,
    section.description,
    ...section.options.flatMap((option) => [option.label, option.description, option.warning]),
  ]).filter((text) => typeof text === 'string' && text.trim());
}

// Each path whole: the gate's lane selection reads them off this source (scripts/ci/lane-core-reads.mjs).
const diagnosticsUrls = [
  new URL('../../../../native/core/crates/mixdog-core-domains/src/domains/diagnostics.rs', import.meta.url),
  new URL('../../../../native/core/crates/mixdog-core-domains/src/domains/diagnostics/issues.rs', import.meta.url),
];

/** Every reason the core gives for a repair that failed (`Err(phrase("…"))`, `refused(&phrase("…"))`): the Doctor card puts
 *  it under the row as it comes (command-surface-doctor.tsx), so no `t('…')` literal exists in source. The card has its own
 *  words for the problems, and shows no clause of a check. */
function doctorPhraseUiKeys() {
  const source = diagnosticsUrls.map((url) => readFileSync(url, 'utf8')).join('\n');
  const reasons = source.matchAll(/\b(?:Err|refused)\(\s*&?phrase(?:_with)?\(\s*("(?:[^"\\]|\\.)*")/g);
  return [...reasons].map(([, literal]) => JSON.parse(literal));
}

export const rendererUrl = new URL('../../src/renderer/', import.meta.url);
export const localesUrl = new URL('locales/', rendererUrl);
export const bootTemplateUrl = new URL('./boot.template.js', import.meta.url);
const clientFailureTextUrl = new URL('../../src/main/protocol/client-failure-text.ts', import.meta.url);
export function readJson(url) {
  const text = readFileSync(url, 'utf8');
  const value = JSON.parse(text);
  const fileName = fileURLToPath(url);
  const source = ts.parseJsonText(fileName, text);
  const visit = (node) => {
    if (ts.isObjectLiteralExpression(node)) {
      const keys = new Set();
      for (const property of node.properties) {
        const key = property.name.text;
        if (keys.has(key)) throw new Error(`Duplicate JSON key ${JSON.stringify(key)} in ${fileName}`);
        keys.add(key);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return value;
}

/** The phrases the Rust core translates itself, through the native catalogs, in the language the desktop publishes
 *  (`host/state/set` `displayPreferences`): the pair-code errors and the fixed texts of a server's notifications. No `nativeT`
 *  literal names them in source, so they are listed here. */
function coreNativeKeys() {
  return readJson(new URL('core-native-keys.json', import.meta.url));
}

/** Untranslatable terms ({ terms, localeExceptions }); every entry must carry a reason. */
export function neutralAllowlist() {
  const list = readJson(new URL('ui-untranslated-allowlist.json', rendererUrl));
  const entries = [
    ...Object.entries(list.terms),
    ...Object.values(list.localeExceptions).flatMap((exceptions) => Object.entries(exceptions)),
  ];
  for (const [key, reason] of entries) {
    if (typeof reason !== 'string' || !reason.trim()) {
      throw new Error(`ui-untranslated-allowlist.json: "${key}" needs a reason`);
    }
  }
  return list;
}

// Both classic-script environments use generated code from the typed owner:
// no independent Chinese-script or preference rules to drift between surfaces.
function classicRuntime(file) {
  const source = readFileSync(new URL(`../../src/shared/${file}`, import.meta.url), 'utf8');
  return ts.transpileModule(source.replace(/^export /gm, ''), {
    compilerOptions: { target: ts.ScriptTarget.ES2019, module: ts.ModuleKind.None },
  }).outputText;
}

export function languageRuntime() {
  return classicRuntime('ui-language.ts');
}

/** The phone/tablet classifier mobile-surface.ts uses, for the boot script. */
export function surfaceRuntime() {
  return classicRuntime('surface-class.ts');
}

export function supportedLanguages() {
  return runInNewContext(`${languageRuntime()}\nSUPPORTED_UI_LANGUAGES.map(({ value }) => value);`);
}

export function pluralVariants(language) {
  const rules = new Intl.PluralRules(language);
  const samples = new Map();
  // Larger Russian examples keep numeric slots numeric in machine drafts
  // (small inflected counts are often spelled out). CLDR still owns selection.
  for (const number of language === 'ru' ? [21, 22, 25, 21.5] : [1, 2, 5, 0, 1.5, 1_000_000]) {
    const category = rules.select(number);
    if (!samples.has(category)) samples.set(category, number);
  }
  const variants = new Map();
  for (const [key, singular] of Object.entries(readJson(new URL('ui-plurals.json', rendererUrl)))) {
    for (const category of rules.resolvedOptions().pluralCategories) {
      const count = samples.get(category);
      if (count === undefined) throw new Error(`No plural sample for ${language}/${category}`);
      variants.set(`${key}_${category}`, { source: count === 1 ? singular : key, count });
    }
  }
  return variants;
}

export function requiredCatalogKeys(keys, language) {
  return new Set([...keys, ...pluralVariants(language).keys()]);
}

export function catalogState() {
  const catalogs = new Map(
    readdirSync(localesUrl)
      .filter((name) => name.endsWith('.json'))
      .sort()
      .map((name) => [name.slice(0, -5), readJson(new URL(name, localesUrl))])
  );
  const sources = collectUiKeys(fileURLToPath(rendererUrl));
  for (const key of TOOL_RESULT_UI_KEYS) sources.set(key, 'src/runtime/shared/tool-result-summary.mjs');
  for (const key of developerOptionUiKeys()) sources.set(key, 'src/runtime/shared/developer-options.mjs');
  for (const key of doctorPhraseUiKeys()) {
    sources.set(key, 'native/core/crates/mixdog-core-domains/src/domains/diagnostics.rs');
  }
  const nativeSources = collectUiKeys(fileURLToPath(new URL('../../src/main/', import.meta.url)), {
    explicitOnly: true,
  });
  const bootSources = collectUiKeys(fileURLToPath(bootTemplateUrl), { explicitOnly: true });
  for (const [key, path] of collectUiKeys(fileURLToPath(rendererUrl), {
    explicitOnly: true,
    functions: ['earlyUiT'],
  }))
    bootSources.set(key, path);
  // The renderer builds a client-library failure's text before i18next has loaded (the phone dials first), from boot.js's catalog.
  for (const key of collectUiKeys(fileURLToPath(clientFailureTextUrl), { explicitOnly: true }).keys())
    bootSources.set(key, 'src/main/protocol/client-failure-text.ts');
  for (const [key, path] of nativeSources) sources.set(key, `main/${path}`);
  for (const key of bootSources.keys()) sources.set(key, 'scripts/i18n/boot.template.js');
  const keys = new Set([
    ...sources.keys(),
    ...readJson(new URL('legacy-ui-keys.json', rendererUrl)),
    ...[...catalogs.values()].flatMap(Object.keys).filter((key) => !PLURAL_SUFFIX.test(key)),
  ]);
  return {
    catalogs,
    sources,
    keys,
    nativeKeys: [...new Set([...nativeSources.keys(), ...coreNativeKeys()])].sort(),
    bootKeys: [...bootSources.keys()].sort(),
  };
}

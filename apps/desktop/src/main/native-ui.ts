import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { uiLanguageForLocale } from '../shared/ui-language';
import { builtMainOutputDir, resolveBuiltMainAssetPath } from './built-paths';

type Catalog = Record<string, string>;
const catalogs = new Map<string, Catalog>();

/** One language of the generated keyed catalogs (shared/native-ui-catalogs.json): the build ships each as
 *  `assets/native-ui/<language>.json`, so main reads only the languages it speaks; source and test runs read the
 *  generated file itself. English has no catalog: its keys are the text. */
function readCatalog(language: string): Catalog {
  try {
    if (builtMainOutputDir()) {
      const file = resolveBuiltMainAssetPath(`native-ui/${language}.json`);
      return file ? (JSON.parse(readFileSync(file, 'utf8')) as Catalog) : {};
    }
    const source = join(dirname(fileURLToPath(import.meta.url)), '../shared/native-ui-catalogs.json');
    return (JSON.parse(readFileSync(source, 'utf8')) as Record<string, Catalog>)[language] ?? {};
  } catch {
    // A native dialog still opens, in English.
    return {};
  }
}

export function translateNativeUi(locale: string, key: string): string {
  const language = uiLanguageForLocale(locale) || 'en';
  let catalog = catalogs.get(language);
  if (!catalog) {
    catalog = language === 'en' ? {} : readCatalog(language);
    catalogs.set(language, catalog);
  }
  return catalog[key] || key;
}
